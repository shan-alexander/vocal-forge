//! Turning a stream of samples into pitch/loudness frames, and scoring exercises.

use serde::{Deserialize, Serialize};

use crate::notes::{cents_between, hz_to_midi, midi_to_hz};
use crate::pitch::{Yin, rms, to_dbfs};

/// One analysis frame (one hop of audio).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Seconds since the tracker started.
    pub t: f32,
    /// Detected fundamental in Hz, `None` when unvoiced or silent.
    pub hz: Option<f32>,
    /// YIN clarity (0..1) of the estimate, 0 when unvoiced.
    pub clarity: f32,
    /// Loudness of the hop in dBFS.
    pub db: f32,
}

/// Streaming pitch + loudness tracker over mono samples.
#[derive(Debug, Clone)]
pub struct Tracker {
    yin: Yin,
    hop: usize,
    window: Vec<f32>,
    pending: Vec<f32>,
    consumed: u64,
}

impl Tracker {
    /// A voice tracker at `sample_rate` producing a frame every ~10.7 ms at 48 kHz.
    pub fn new(sample_rate: u32) -> Self {
        let yin = Yin::for_voice(sample_rate);
        // ~93 frames/s at 48 kHz: smooth trace, cheap enough for the UI thread.
        let hop = (sample_rate as usize / 94).max(64);
        Self {
            window: Vec::with_capacity(yin.frame_len()),
            pending: Vec::with_capacity(hop * 4),
            yin,
            hop,
            consumed: 0,
        }
    }

    /// Sample rate the tracker expects.
    pub fn sample_rate(&self) -> u32 {
        self.yin.sample_rate()
    }

    /// Seconds per frame.
    pub fn hop_secs(&self) -> f32 {
        self.hop as f32 / self.yin.sample_rate() as f32
    }

    /// Feed samples; returns the frames completed by them.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Frame> {
        self.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        let frame_len = self.yin.frame_len();
        let mut start = 0;
        while self.pending.len() - start >= self.hop {
            let chunk = &self.pending[start..start + self.hop];
            start += self.hop;
            self.consumed += self.hop as u64;
            self.window.extend_from_slice(chunk);
            if self.window.len() > frame_len {
                let excess = self.window.len() - frame_len;
                self.window.drain(..excess);
            }
            let db = to_dbfs(rms(chunk));
            let est = if self.window.len() == frame_len {
                self.yin.detect(&self.window)
            } else {
                None
            };
            out.push(Frame {
                t: self.consumed as f32 / self.yin.sample_rate() as f32,
                hz: est.map(|e| e.hz),
                clarity: est.map_or(0.0, |e| e.clarity),
                db,
            });
        }
        self.pending.drain(..start);
        out
    }
}

/// Result of a sustained-vowel crescendo attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrescendoResult {
    pub target_hz: f32,
    pub duration_secs: f32,
    pub voiced_secs: f32,
    /// Median sung pitch (Hz) over voiced frames.
    pub median_hz: f32,
    pub lowest_hz: f32,
    pub highest_hz: f32,
    /// Standard deviation of pitch around its own mean, in cents.
    pub pitch_sd_cents: f32,
    /// Mean absolute distance from the target, in cents.
    pub mean_abs_cents_off: f32,
    /// Fraction of voiced frames within ±50 cents of the target.
    pub on_target_ratio: f32,
    /// Fraction of voiced frames within ±25 cents of the target.
    pub tight_ratio: f32,
    /// Loudness at the start (first 20 % of voiced frames), dBFS.
    pub start_db: f32,
    /// Loudness at the end (last 20 % of voiced frames), dBFS.
    pub end_db: f32,
    /// Linear-fit slope of loudness against time, dB/s.
    pub ramp_slope_db_per_s: f32,
    /// Correlation of loudness with time (1.0 = perfectly steady rise).
    pub ramp_r: f32,
    /// 0–100: lower pitch wobble is better.
    pub stability_score: f32,
    /// 0–100: share of time on target.
    pub target_score: f32,
    /// 0–100: size and smoothness of the soft-to-loud ramp.
    pub ramp_score: f32,
    /// Mean of the three scores.
    pub overall_score: f32,
    pub completed: bool,
}

/// Loudness rise (dB) that earns the full size component of the ramp score.
pub const FULL_RAMP_DB: f32 = 12.0;

/// Score a crescendo attempt. Returns `None` if nothing was voiced.
pub fn analyze_crescendo(
    frames: &[Frame],
    target_hz: f32,
    planned_secs: f32,
) -> Option<CrescendoResult> {
    let voiced: Vec<(f32, f32, f32)> = frames
        .iter()
        .filter_map(|f| f.hz.map(|hz| (f.t, hz, f.db)))
        .collect();
    if voiced.len() < 3 {
        return None;
    }
    let duration = frames.last()?.t - frames.first()?.t;
    let hop = if frames.len() > 1 {
        duration / (frames.len() - 1) as f32
    } else {
        0.0
    };
    let voiced_secs = voiced.len() as f32 * hop;

    let mut hzs: Vec<f32> = voiced.iter().map(|v| v.1).collect();
    hzs.sort_by(f32::total_cmp);
    let median_hz = hzs[hzs.len() / 2];

    let cents: Vec<f32> = voiced
        .iter()
        .map(|v| cents_between(target_hz, v.1))
        .collect();
    let n = cents.len() as f32;
    let mean_c = cents.iter().sum::<f32>() / n;
    let sd = (cents.iter().map(|c| (c - mean_c).powi(2)).sum::<f32>() / n).sqrt();
    let mean_abs = cents.iter().map(|c| c.abs()).sum::<f32>() / n;
    let on_target = cents.iter().filter(|c| c.abs() <= 50.0).count() as f32 / n;
    let tight = cents.iter().filter(|c| c.abs() <= 25.0).count() as f32 / n;

    let k = (voiced.len() / 5).max(1);
    let start_db = voiced[..k].iter().map(|v| v.2).sum::<f32>() / k as f32;
    let end_db = voiced[voiced.len() - k..].iter().map(|v| v.2).sum::<f32>() / k as f32;
    let (slope, r) = linear_fit(voiced.iter().map(|v| (v.0, v.2)));

    let stability_score = (100.0 - 2.0 * sd).clamp(0.0, 100.0);
    let target_score = 100.0 * on_target;
    let rise = ((end_db - start_db) / FULL_RAMP_DB).clamp(0.0, 1.0);
    let smooth = r.clamp(0.0, 1.0);
    let ramp_score = 100.0 * (0.6 * rise + 0.4 * smooth * smooth);
    let overall = (stability_score + target_score + ramp_score) / 3.0;
    let completed = voiced_secs >= (0.6 * planned_secs).max(2.0);

    Some(CrescendoResult {
        target_hz,
        duration_secs: duration,
        voiced_secs,
        median_hz,
        lowest_hz: hzs[0],
        highest_hz: hzs[hzs.len() - 1],
        pitch_sd_cents: sd,
        mean_abs_cents_off: mean_abs,
        on_target_ratio: on_target,
        tight_ratio: tight,
        start_db,
        end_db,
        ramp_slope_db_per_s: slope,
        ramp_r: r,
        stability_score,
        target_score,
        ramp_score,
        overall_score: overall,
        completed,
    })
}

/// Least-squares slope and Pearson correlation of `(x, y)` points.
fn linear_fit(points: impl Iterator<Item = (f32, f32)>) -> (f32, f32) {
    let pts: Vec<(f64, f64)> = points.map(|(x, y)| (x as f64, y as f64)).collect();
    let n = pts.len() as f64;
    if n < 2.0 {
        return (0.0, 0.0);
    }
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (x, y) in &pts {
        sxy += (x - mx) * (y - my);
        sxx += (x - mx).powi(2);
        syy += (y - my).powi(2);
    }
    if sxx <= f64::EPSILON {
        return (0.0, 0.0);
    }
    let slope = sxy / sxx;
    let r = if syy <= f64::EPSILON {
        0.0
    } else {
        sxy / (sxx * syy).sqrt()
    };
    (slope as f32, r as f32)
}

/// Tracks the lowest and highest pitch *held* for a minimum time, so momentary
/// glitches (octave jumps, cracks) don't count toward the range.
#[derive(Debug, Clone)]
pub struct RangeTracker {
    hold_secs: f32,
    tolerance_semitones: f32,
    run: Option<Run>,
    pub lowest_hz: Option<f32>,
    pub highest_hz: Option<f32>,
}

#[derive(Debug, Clone)]
struct Run {
    start_t: f32,
    last_t: f32,
    sum_midi: f32,
    n: u32,
}

impl Default for RangeTracker {
    fn default() -> Self {
        Self::new(0.35, 0.5)
    }
}

impl RangeTracker {
    /// A note counts once held for `hold_secs` within ±`tolerance_semitones`.
    pub fn new(hold_secs: f32, tolerance_semitones: f32) -> Self {
        Self {
            hold_secs,
            tolerance_semitones,
            run: None,
            lowest_hz: None,
            highest_hz: None,
        }
    }

    /// Feed one frame.
    pub fn push(&mut self, frame: &Frame) {
        let Some(hz) = frame.hz else {
            self.run = None;
            return;
        };
        let m = hz_to_midi(hz);
        match &mut self.run {
            Some(run) if (m - run.sum_midi / run.n as f32).abs() <= self.tolerance_semitones => {
                run.sum_midi += m;
                run.n += 1;
                run.last_t = frame.t;
            }
            _ => {
                self.run = Some(Run {
                    start_t: frame.t,
                    last_t: frame.t,
                    sum_midi: m,
                    n: 1,
                });
            }
        }
        let run = self.run.as_ref().expect("run was just set");
        if run.last_t - run.start_t >= self.hold_secs {
            let held = midi_to_hz(run.sum_midi / run.n as f32);
            self.lowest_hz = Some(self.lowest_hz.map_or(held, |l| l.min(held)));
            self.highest_hz = Some(self.highest_hz.map_or(held, |h| h.max(held)));
        }
    }

    /// Range span in semitones, if both ends are known.
    pub fn span_semitones(&self) -> Option<f32> {
        Some(hz_to_midi(self.highest_hz?) - hz_to_midi(self.lowest_hz?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::DemoVoice;

    const SR: u32 = 48_000;

    fn run_tracker(samples: &[f32]) -> Vec<Frame> {
        let mut tr = Tracker::new(SR);
        // Feed in odd-sized chunks like an audio callback would.
        samples.chunks(733).flat_map(|c| tr.push(c)).collect()
    }

    #[test]
    fn tracker_follows_a_steady_tone() {
        let hz = 196.0;
        let x: Vec<f32> = (0..SR as usize)
            .map(|i| 0.3 * (std::f32::consts::TAU * hz * i as f32 / SR as f32).sin())
            .collect();
        let frames = run_tracker(&x);
        assert!(frames.len() > 80, "got {} frames", frames.len());
        let voiced: Vec<f32> = frames.iter().filter_map(|f| f.hz).collect();
        assert!(voiced.len() as f32 > frames.len() as f32 * 0.8);
        for v in voiced {
            assert!((v - hz).abs() / hz < 0.01, "{v}");
        }
        assert!(frames.windows(2).all(|w| w[1].t > w[0].t));
    }

    #[test]
    fn good_synthetic_crescendo_scores_well() {
        let target = midi_to_hz(57.0); // A3
        let mut voice = DemoVoice::new(SR, target);
        voice.set_cycle(6.0, 0.0);
        let x: Vec<f32> = (0..(SR as usize * 6))
            .map(|_| voice.next_sample())
            .collect();
        let frames = run_tracker(&x);
        let r = analyze_crescendo(&frames, target, 6.0).expect("voiced");
        assert!(r.completed, "{r:?}");
        assert!(r.on_target_ratio > 0.9, "{r:?}");
        assert!(r.pitch_sd_cents < 30.0, "{r:?}");
        assert!(r.end_db - r.start_db > 15.0, "{r:?}");
        assert!(r.ramp_r > 0.8, "{r:?}");
        assert!(r.overall_score > 70.0, "{r:?}");
        assert!((r.median_hz - target).abs() / target < 0.02);
    }

    #[test]
    fn off_target_flat_crescendo_scores_poorly() {
        let target = midi_to_hz(57.0);
        // Sing a whole tone flat, at constant loudness.
        let sung = midi_to_hz(55.0);
        let x: Vec<f32> = (0..(SR as usize * 4))
            .map(|i| 0.2 * (std::f32::consts::TAU * sung * i as f32 / SR as f32).sin())
            .collect();
        let frames = run_tracker(&x);
        let r = analyze_crescendo(&frames, target, 4.0).unwrap();
        assert!(r.on_target_ratio < 0.05, "{r:?}");
        assert!((r.mean_abs_cents_off - 200.0).abs() < 10.0, "{r:?}");
        assert!(r.ramp_score < 40.0, "{r:?}");
        assert!(
            r.stability_score > 90.0,
            "steady pitch is still stable: {r:?}"
        );
    }

    #[test]
    fn silence_has_no_result() {
        let frames = run_tracker(&vec![0.0; SR as usize]);
        assert!(analyze_crescendo(&frames, 220.0, 1.0).is_none());
    }

    #[test]
    fn linear_fit_basics() {
        let (s, r) = linear_fit((0..10).map(|i| (i as f32, 2.0 * i as f32 + 1.0)));
        assert!((s - 2.0).abs() < 1e-5 && (r - 1.0).abs() < 1e-5);
        let (s, r) = linear_fit((0..10).map(|i| (i as f32, 5.0)));
        assert_eq!((s, r), (0.0, 0.0));
    }

    fn frame(t: f32, hz: Option<f32>) -> Frame {
        Frame {
            t,
            hz,
            clarity: 1.0,
            db: -20.0,
        }
    }

    #[test]
    fn range_tracker_needs_held_notes() {
        let mut rt = RangeTracker::new(0.3, 0.5);
        let mut t = 0.0;
        let mut feed = |rt: &mut RangeTracker, hz: Option<f32>, secs: f32| {
            let end = t + secs;
            while t < end {
                rt.push(&frame(t, hz));
                t += 0.01;
            }
        };
        // A brief 50 ms blip at 800 Hz must not count.
        feed(&mut rt, Some(800.0), 0.05);
        assert_eq!(rt.highest_hz, None);
        feed(&mut rt, Some(midi_to_hz(48.0)), 0.5); // C3 held
        feed(&mut rt, None, 0.1);
        feed(&mut rt, Some(midi_to_hz(67.0)), 0.5); // G4 held
        feed(&mut rt, Some(midi_to_hz(40.0)), 0.1); // E2 too short
        let lo = hz_to_midi(rt.lowest_hz.unwrap());
        let hi = hz_to_midi(rt.highest_hz.unwrap());
        assert!((lo - 48.0).abs() < 0.01, "{lo}");
        assert!((hi - 67.0).abs() < 0.01, "{hi}");
        assert!((rt.span_semitones().unwrap() - 19.0).abs() < 0.02);
    }
}
