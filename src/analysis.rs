//! Turning a stream of samples into pitch/loudness frames, and scoring exercises.

use serde::{Deserialize, Serialize};

use crate::notes::{cents_between, hz_to_midi, midi_to_hz};
use crate::pitch::{Yin, mean, rms_around, to_dbfs};
use crate::spectrum::{Spectrum, hnr_from_clarity, resonance_score};

/// One analysis frame (one hop of audio).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Seconds since the tracker started.
    pub t: f32,
    /// Detected fundamental in Hz, `None` when unvoiced or silent.
    pub hz: Option<f32>,
    /// YIN clarity (0..1) of the estimate, 0 when unvoiced.
    pub clarity: f32,
    /// Loudness of the hop in dBFS, without any constant (DC) offset from the
    /// microphone, so it can be compared with the gate.
    pub db: f32,
    /// Singer's-formant ratio (2–4 kHz vs the voice band) in dB, when voiced.
    pub ring_db: Option<f32>,
    /// Harmonic-to-noise ratio in dB (from YIN clarity), when voiced.
    pub hnr_db: Option<f32>,
}

impl Frame {
    /// A voiced frame with no spectral data (handy in tests and simulations).
    pub fn voiced(t: f32, hz: f32, db: f32) -> Self {
        Self {
            t,
            hz: Some(hz),
            clarity: 1.0,
            db,
            ring_db: None,
            hnr_db: None,
        }
    }

    /// A frame with no detected pitch.
    pub fn unvoiced(t: f32, db: f32) -> Self {
        Self {
            t,
            hz: None,
            clarity: 0.0,
            db,
            ring_db: None,
            hnr_db: None,
        }
    }

    /// Resonance estimate (0–100) for this frame, if it has spectral data.
    pub fn resonance(&self) -> Option<f32> {
        Some(resonance_score(self.ring_db?, self.hnr_db?))
    }
}

/// Highest rate the pitch detector itself runs at; faster input is decimated so
/// 96/192 kHz interfaces don't make the UI thread do 4–16× the work.
const MAX_DETECT_RATE: u32 = 32_000;
/// If more than this many seconds of audio are queued the tracker skips ahead
/// (keeping time correct) instead of falling further behind.
const MAX_BACKLOG_SECS: f64 = 1.0;

/// Streaming pitch + loudness tracker over mono samples.
#[derive(Debug, Clone)]
pub struct Tracker {
    yin: Yin,
    /// Whether `yin` is the wider, octave-checking range-training detector.
    range_mode: bool,
    /// The last gate set, so changing detectors keeps it.
    gate_db: Option<f32>,
    /// Input sample rate (before decimation).
    input_rate: u32,
    /// Input samples averaged into one detector sample.
    decimate: usize,
    /// Hop size in input samples (a multiple of `decimate`).
    hop: usize,
    window: Vec<f32>,
    pending: Vec<f32>,
    consumed: u64,
    /// Most recent raw (undecimated) samples for the spectral analysis.
    raw: Vec<f32>,
    spectrum: Spectrum,
    power: Vec<f32>,
}

impl Tracker {
    /// A voice tracker at `sample_rate` producing ~94 frames per second.
    ///
    /// Rates below 8 kHz are treated as 8 kHz so a broken device can't cause a panic.
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000);
        let decimate = (sr / MAX_DETECT_RATE).max(1) as usize;
        let yin = Yin::for_voice(sr / decimate as u32);
        let hop = ((sr as usize / 94) / decimate).max(32) * decimate;
        Self {
            window: Vec::with_capacity(yin.frame_len()),
            pending: Vec::with_capacity(hop * 4),
            yin,
            range_mode: false,
            gate_db: None,
            input_rate: sr,
            decimate,
            hop,
            consumed: 0,
            raw: Vec::new(),
            spectrum: Spectrum::new(if sr > 50_000 { 4096 } else { 2048 }),
            power: Vec::new(),
        }
    }

    /// Sample rate the tracker expects.
    pub fn sample_rate(&self) -> u32 {
        self.input_rate
    }

    /// Seconds per frame.
    pub fn hop_secs(&self) -> f32 {
        self.hop as f32 / self.input_rate as f32
    }

    /// Set the loudness (dBFS, DC removed) below which audio counts as silence.
    pub fn set_gate_db(&mut self, db: f32) {
        self.gate_db = Some(db);
        self.yin.set_silence_db(db);
    }

    /// Switch between the everyday detector ([`Yin::for_voice`]) and the
    /// range-training one ([`Yin::for_range`]). Changing it starts the pitch
    /// window afresh; asking for the current mode does nothing.
    pub fn set_range_mode(&mut self, on: bool) {
        if on == self.range_mode {
            return;
        }
        let rate = self.input_rate / self.decimate as u32;
        self.yin = if on {
            Yin::for_range(rate)
        } else {
            Yin::for_voice(rate)
        };
        if let Some(db) = self.gate_db {
            self.yin.set_silence_db(db);
        }
        self.range_mode = on;
        self.window.clear();
    }

    /// Account for samples the input dropped just before the next push.
    /// The input queue drops its oldest samples, so the loss precedes everything
    /// drained with it. Any partial hop left from before the gap is discarded
    /// too, with its time kept, so no frame joins audio across the discontinuity.
    pub(crate) fn skip_lost(&mut self, lost: u64) {
        if lost == 0 {
            return;
        }
        self.consumed = self
            .consumed
            .saturating_add(lost)
            .saturating_add(self.pending.len() as u64);
        self.pending.clear();
        self.window.clear();
        self.raw.clear();
    }

    /// Feed samples; returns the frames completed by them.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Frame> {
        self.pending.extend_from_slice(samples);
        // Fell badly behind (UI stall)? Skip the oldest audio but keep the clock right.
        let max_backlog = (self.input_rate as f64 * MAX_BACKLOG_SECS) as usize;
        if self.pending.len() > max_backlog {
            let drop = (self.pending.len() - max_backlog) / self.hop * self.hop;
            self.pending.drain(..drop);
            self.consumed += drop as u64;
            self.window.clear();
            self.raw.clear();
        }
        let mut out = Vec::new();
        let frame_len = self.yin.frame_len();
        let mut start = 0;
        while self.pending.len() - start >= self.hop {
            let chunk = &self.pending[start..start + self.hop];
            start += self.hop;
            self.consumed += self.hop as u64;
            self.raw.extend_from_slice(chunk);
            let keep = self.spectrum.len();
            if self.raw.len() > keep {
                let excess = self.raw.len() - keep;
                self.raw.drain(..excess);
            }
            if self.decimate == 1 {
                self.window.extend_from_slice(chunk);
            } else {
                self.window.extend(
                    chunk
                        .chunks_exact(self.decimate)
                        .map(|g| g.iter().sum::<f32>() / self.decimate as f32),
                );
            }
            if self.window.len() > frame_len {
                let excess = self.window.len() - frame_len;
                self.window.drain(..excess);
            }
            // The offset is taken from the longer pitch window: one hop can be
            // shorter than a period of a low note, whose own mean is not zero.
            let db = to_dbfs(rms_around(chunk, mean(&self.window)));
            let est = if self.window.len() == frame_len {
                self.yin.detect(&self.window)
            } else {
                None
            };
            let ring_db = est.and_then(|_| {
                self.spectrum
                    .ring_db(&self.raw, self.input_rate, &mut self.power)
            });
            out.push(Frame {
                t: (self.consumed as f64 / self.input_rate as f64) as f32,
                hz: est.map(|e| e.hz),
                clarity: est.map_or(0.0, |e| e.clarity),
                db,
                ring_db,
                hnr_db: est.map(|e| hnr_from_clarity(e.clarity)),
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
    let hop = frame_hop(frames);
    let voiced_secs = voiced.len() as f32 * hop;

    let mut hzs: Vec<f32> = voiced.iter().map(|v| v.1).collect();
    hzs.sort_by(f32::total_cmp);
    let median_hz = hzs[hzs.len() / 2];

    let cents: Vec<f32> = voiced
        .iter()
        .map(|v| cents_between(target_hz, v.1))
        .collect();
    let n = cents.len() as f32;
    // Wobble is measured on frames near the sung pitch, so a tracker glitch
    // (an octave jump, a cracked note) doesn't swamp the stability score.
    let median_c = cents_between(target_hz, median_hz);
    let near: Vec<f32> = cents
        .iter()
        .copied()
        .filter(|c| (c - median_c).abs() <= 600.0)
        .collect();
    let mean_c = near.iter().sum::<f32>() / near.len() as f32;
    let sd = (near.iter().map(|c| (c - mean_c).powi(2)).sum::<f32>() / near.len() as f32).sqrt();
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
        // 5th / 95th percentile: robust against single-frame glitches.
        lowest_hz: percentile_sorted(&hzs, 0.05),
        highest_hz: percentile_sorted(&hzs, 0.95),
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

/// Seconds per frame, estimated from consecutive timestamps without allocating.
///
/// [`Tracker`] emits frames at a fixed interval but skips ahead when more than a
/// second of audio is queued. Those long intervals are gaps, not longer frames,
/// so only the usual intervals are averaged. Uniform recordings (and recordings
/// too short to distinguish a gap) keep the average from the first frame to the last.
pub(crate) fn frame_hop(frames: &[Frame]) -> f32 {
    let [first, .., last] = frames else {
        return 0.0;
    };
    let average = (last.t - first.t) / (frames.len() - 1) as f32;
    let intervals = || frames.windows(2).map(|w| w[1].t - w[0].t);
    let (mut shortest, mut longest) = (f32::INFINITY, 0.0f32);
    for d in intervals() {
        if d.is_finite() && d > 0.0 {
            shortest = shortest.min(d);
            longest = longest.max(d);
        }
    }
    // A single missing frame doubles the interval between its neighbours.
    let limit = shortest * 1.5;
    if !shortest.is_finite() || longest <= limit {
        return average;
    }
    let (mut sum, mut count) = (0.0f64, 0usize);
    for d in intervals() {
        if d.is_finite() && d > 0.0 && d <= limit {
            sum += f64::from(d);
            count += 1;
        }
    }
    (sum / count as f64) as f32
}

/// Value at fraction `q` (0..=1) of an ascending-sorted, non-empty slice.
pub fn percentile_sorted(sorted: &[f32], q: f32) -> f32 {
    let idx = ((sorted.len() - 1) as f32 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx]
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

/// Longest pause in pitch detection, in seconds, that does not end a held note.
/// About six frames at the tracker's ~94 frames per second.
const RANGE_BRIDGE_SECS: f32 = 0.06;

/// Tracks the lowest and highest pitch *held* for a minimum time, so momentary
/// glitches (octave jumps, cracks) don't count toward the range.
///
/// A pause in detection of up to 60 ms does not end a held note, matching the
/// held-note reader used by range training; a longer silence does.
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
            // A short dropout keeps the run; only a real silence ends it.
            if self
                .run
                .as_ref()
                .is_some_and(|run| frame.t - run.last_t > RANGE_BRIDGE_SECS)
            {
                self.run = None;
            }
            return;
        };
        let m = hz_to_midi(hz);
        match &mut self.run {
            Some(run)
                if frame.t - run.last_t <= RANGE_BRIDGE_SECS
                    && (m - run.sum_midi / run.n as f32).abs() <= self.tolerance_semitones =>
            {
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

    /// The same sound with and without a constant offset reads equally loud, at
    /// every kind of rate (48 kHz direct, 96 and 192 kHz decimated).
    #[test]
    fn loudness_ignores_a_dc_offset() {
        for sr in [44_100u32, 48_000, 96_000, 192_000] {
            for hz in [82.4f32, 220.0, 880.0] {
                let tone = |offset: f32| -> Vec<Frame> {
                    let x: Vec<f32> = (0..sr as usize / 2)
                        .map(|i| {
                            0.01 * (std::f32::consts::TAU * hz * i as f32 / sr as f32).sin()
                                + offset
                        })
                        .collect();
                    Tracker::new(sr).push(&x)
                };
                let (clean, offset) = (tone(0.0), tone(-0.05));
                // -43 dBFS: a 0.01 sine. Skip the start, where the window is filling.
                let level = mean_db(&clean[5..]);
                assert!((level + 43.0).abs() < 0.3, "{sr} Hz, {hz}: {level}");
                for (a, b) in clean.iter().zip(&offset) {
                    assert!((a.db - b.db).abs() < 0.05, "{sr} Hz, {hz}: {a:?} {b:?}");
                }
            }
        }
        // Silence on such a microphone is silence.
        let quiet = Tracker::new(48_000).push(&vec![0.05; 48_000]);
        assert!(quiet.iter().all(|f| f.db < -90.0), "{:?}", quiet.last());
    }

    fn mean_db(frames: &[Frame]) -> f32 {
        frames.iter().map(|f| f.db).sum::<f32>() / frames.len() as f32
    }

    /// Calibrating on a microphone with an offset must not set the gate above
    /// the singer: the gate is compared with loudness that has it removed.
    #[test]
    fn a_soft_voice_is_heard_after_calibrating_with_a_dc_offset() {
        let offset = 0.05f32;
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed as f32 / u32::MAX as f32 - 0.5) * 0.002
        };
        let room: Vec<f32> = (0..SR).map(|_| noise() + offset).collect();
        let c = crate::scoring::calibrate_noise(&run_tracker(&room)).unwrap();
        assert!(c.gate_db < -50.0, "{c:?}");

        let mut tr = Tracker::new(SR);
        tr.set_gate_db(c.gate_db);
        let voice: Vec<f32> = (0..SR)
            .map(|i| {
                0.03 * (std::f32::consts::TAU * 196.0 * i as f32 / SR as f32).sin()
                    + noise()
                    + offset
            })
            .collect();
        let frames = tr.push(&voice);
        let heard = frames.iter().filter(|f| f.hz.is_some()).count();
        assert!(heard * 10 > frames.len() * 9, "{heard} of {}", frames.len());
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
            ring_db: None,
            hnr_db: None,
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

    #[test]
    fn range_tracker_bridges_short_dropouts_but_not_silence() {
        let hz = midi_to_hz(48.0);
        let hop = 0.0107;
        // A held C3 with one undetected frame every 20 frames (~0.2 s).
        let mut rt = RangeTracker::default();
        for i in 0..200 {
            let dropped = i % 20 == 19;
            rt.push(&frame(
                i as f32 * hop,
                if dropped { None } else { Some(hz) },
            ));
        }
        let lo = hz_to_midi(rt.lowest_hz.expect("dropouts must not hide a held note"));
        assert!((lo - 48.0).abs() < 0.01, "{lo}");

        // Two 0.2 s pieces of C3 separated by 0.3 s of silence are not one hold.
        let mut rt = RangeTracker::default();
        let mut t = 0.0;
        for voiced in [true, false, true] {
            for _ in 0..if voiced { 19 } else { 28 } {
                rt.push(&frame(t, voiced.then_some(hz)));
                t += hop;
            }
        }
        assert_eq!(rt.lowest_hz, None, "silence must still end a hold");

        // A dropout does not join two different notes into one hold.
        let mut rt = RangeTracker::default();
        let mut t = 0.0;
        for note in [48.0f32, 60.0] {
            for _ in 0..45 {
                rt.push(&frame(t, Some(midi_to_hz(note))));
                t += hop;
            }
            rt.push(&frame(t, None));
            t += hop;
        }
        let lo = hz_to_midi(rt.lowest_hz.unwrap());
        let hi = hz_to_midi(rt.highest_hz.unwrap());
        assert!(
            (lo - 48.0).abs() < 0.01 && (hi - 60.0).abs() < 0.01,
            "{lo} {hi}"
        );
    }

    #[test]
    fn tracker_survives_extreme_rates_and_chunking() {
        for sr in [1u32, 4_000, 8_000, 22_050, 44_100, 96_000, 192_000] {
            let mut tr = Tracker::new(sr);
            let real = sr.max(8_000);
            assert_eq!(tr.sample_rate(), real);
            let x: Vec<f32> = (0..real as usize)
                .map(|i| 0.3 * (std::f32::consts::TAU * 220.0 * i as f32 / real as f32).sin())
                .collect();
            let frames: Vec<Frame> = x.chunks(1000).flat_map(|c| tr.push(c)).collect();
            assert!(frames.len() > 60, "sr {sr}: {} frames", frames.len());
            let voiced: Vec<f32> = frames.iter().filter_map(|f| f.hz).collect();
            assert!(voiced.len() > frames.len() / 2, "sr {sr}");
            for v in voiced {
                assert!((v - 220.0).abs() / 220.0 < 0.01, "sr {sr}: {v}");
            }
            let last = frames.last().unwrap().t;
            assert!((last - 1.0).abs() < 0.05, "sr {sr}: clock {last}");
        }
    }

    #[test]
    fn tracker_skips_ahead_when_far_behind_but_keeps_time() {
        let mut tr = Tracker::new(48_000);
        // Ten seconds arrive in one go (a UI stall).
        let x = vec![0.0f32; 480_000];
        let frames = tr.push(&x);
        assert!(
            frames.len() < 120,
            "only ~1 s is analysed, got {}",
            frames.len()
        );
        let t = frames.last().unwrap().t;
        assert!(
            (t - 10.0).abs() < 0.05,
            "clock must still read 10 s, got {t}"
        );
    }

    #[test]
    fn tracker_gate_rejects_quiet_sound() {
        let mut tr = Tracker::new(48_000);
        let quiet: Vec<f32> = (0..48_000)
            .map(|i| 0.005 * (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin())
            .collect();
        assert!(tr.push(&quiet).iter().any(|f| f.hz.is_some()));
        let mut tr = Tracker::new(48_000);
        tr.set_gate_db(-30.0);
        assert!(tr.push(&quiet).iter().all(|f| f.hz.is_none()));
    }

    #[test]
    fn long_runs_keep_a_precise_clock() {
        let mut tr = Tracker::new(48_000);
        let chunk = vec![0.0f32; 48_000];
        let mut last = 0.0;
        for _ in 0..600 {
            // ten minutes
            if let Some(f) = tr.push(&chunk).last() {
                last = f.t;
            }
        }
        assert!((last - 600.0).abs() < 0.02, "{last}");
    }

    #[test]
    fn a_glitch_frame_does_not_ruin_scores() {
        let target = midi_to_hz(57.0);
        let mut frames: Vec<Frame> = (0..300)
            .map(|i| {
                Frame::voiced(
                    i as f32 * 0.0107,
                    target * 2f32.powf(((i as f32 * 0.4).sin() * 8.0) / 1200.0),
                    -40.0 + i as f32 * 0.08,
                )
            })
            .collect();
        let clean = analyze_crescendo(&frames, target, 3.0).unwrap();
        // One octave-error frame and one sub-bass glitch.
        frames[100].hz = Some(target * 2.0);
        frames[200].hz = Some(40.0);
        let noisy = analyze_crescendo(&frames, target, 3.0).unwrap();
        assert!(
            noisy.pitch_sd_cents < clean.pitch_sd_cents + 3.0,
            "{noisy:?}"
        );
        assert!(
            noisy.highest_hz < target * 1.05,
            "range uses a robust percentile"
        );
        assert!(noisy.lowest_hz > target * 0.95);
        assert!(noisy.on_target_ratio > 0.98);
    }

    #[test]
    fn percentile_edges() {
        assert_eq!(percentile_sorted(&[5.0], 0.5), 5.0);
        assert_eq!(percentile_sorted(&[1.0, 2.0, 3.0], 0.0), 1.0);
        assert_eq!(percentile_sorted(&[1.0, 2.0, 3.0], 1.0), 3.0);
        assert_eq!(percentile_sorted(&[1.0, 2.0, 3.0], 9.0), 3.0);
    }

    #[test]
    fn range_mode_reaches_lower_and_higher_and_switches_back() {
        fn last_pitch(tracker: &mut Tracker, hz: f32) -> Option<f32> {
            let sr = tracker.sample_rate() as f32;
            let x: Vec<f32> = (0..(sr * 0.2) as usize)
                .map(|i| 0.3 * (std::f32::consts::TAU * hz * i as f32 / sr).sin())
                .collect();
            tracker.push(&x).last().and_then(|f| f.hz)
        }
        for sr in [44_100u32, 48_000, 96_000] {
            let mut t = Tracker::new(sr);
            t.set_gate_db(-50.0);
            t.set_range_mode(true);
            for hz in [49.0f32, 1318.5] {
                let got = last_pitch(&mut t, hz).expect("pitch");
                assert!((got / hz - 1.0).abs() < 0.01, "{sr}: {hz} read as {got}");
            }
            t.set_range_mode(false);
            let got = last_pitch(&mut t, 220.0).expect("pitch");
            assert!((got - 220.0).abs() < 2.0, "{sr}: {got}");
        }
    }
}
