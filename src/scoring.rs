//! Scoring for the guided exercises. Everything here is a pure function over
//! analysis [`Frame`]s so it can be unit-tested without audio or a window.
//!
//! Conventions: scores are `0.0..=100.0`; "cents" are hundredths of a semitone;
//! "voiced" means the pitch detector found a pitch in that frame.

use serde::{Deserialize, Serialize};

use crate::analysis::{Frame, frame_hop as hop_of, percentile_sorted};
use crate::notes::{cents_between, hz_to_midi, midi_to_hz};

/// Loudness gate (dBFS) used when a singer hasn't calibrated their microphone.
pub const DEFAULT_GATE_DB: f32 = -50.0;

/// Cents error folded into ±600 so singing the right note an octave away counts
/// as correct (people with lower or higher voices match an octave off).
pub fn fold_octave(cents: f32) -> f32 {
    let c = cents.rem_euclid(1200.0);
    if c > 600.0 { c - 1200.0 } else { c }
}

fn clamp100(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

fn mean(v: &[f32]) -> f32 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f32>() / v.len() as f32
    }
}

fn std_dev(v: &[f32]) -> f32 {
    if v.len() < 2 {
        return 0.0;
    }
    let m = mean(v);
    (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
}

// ---------------------------------------------------------------------------------
// Diaphragmatic breathing
// ---------------------------------------------------------------------------------

/// A paced breathing routine: inhale, optional hold, then a long hissed exhale.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BreathingPlan {
    pub inhale_secs: f32,
    pub hold_secs: f32,
    pub exhale_secs: f32,
    pub cycles: u32,
}

impl Default for BreathingPlan {
    fn default() -> Self {
        Self {
            inhale_secs: 4.0,
            hold_secs: 2.0,
            exhale_secs: 10.0,
            cycles: 4,
        }
    }
}

/// Which part of a cycle the pacer is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BreathPhase {
    /// Breathing in.
    Inhale,
    /// Holding the breath.
    Hold,
    /// The long hissed exhale.
    Exhale,
}

/// Where the pacer is at a given time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PacerState {
    pub cycle: u32,
    pub phase: BreathPhase,
    /// 0..1 through the current phase.
    pub progress: f32,
    /// Seconds left in the current phase.
    pub remaining: f32,
}

impl BreathingPlan {
    /// Length of one cycle.
    pub fn cycle_secs(&self) -> f32 {
        self.inhale_secs + self.hold_secs + self.exhale_secs
    }

    /// Length of the whole routine.
    pub fn total_secs(&self) -> f32 {
        self.cycle_secs() * self.cycles as f32
    }

    /// Pacer state `t` seconds after the routine started; `None` once it's over.
    pub fn state_at(&self, t: f32) -> Option<PacerState> {
        if !t.is_finite() || t < 0.0 || t >= self.total_secs() || self.cycle_secs() <= 0.0 {
            return None;
        }
        let cycle = (t / self.cycle_secs()) as u32;
        let local = t - cycle as f32 * self.cycle_secs();
        let (phase, start, len) = if local < self.inhale_secs {
            (BreathPhase::Inhale, 0.0, self.inhale_secs)
        } else if local < self.inhale_secs + self.hold_secs {
            (BreathPhase::Hold, self.inhale_secs, self.hold_secs)
        } else {
            (
                BreathPhase::Exhale,
                self.inhale_secs + self.hold_secs,
                self.exhale_secs,
            )
        };
        let into = local - start;
        Some(PacerState {
            cycle,
            phase,
            progress: if len > 0.0 {
                (into / len).clamp(0.0, 1.0)
            } else {
                1.0
            },
            remaining: (len - into).max(0.0),
        })
    }

    /// Time window `(start, end)` of the exhale of `cycle`, relative to the routine start.
    pub fn exhale_window(&self, cycle: u32) -> (f32, f32) {
        let start = cycle as f32 * self.cycle_secs() + self.inhale_secs + self.hold_secs;
        (start, start + self.exhale_secs)
    }
}

/// Score of one hissed exhale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExhaleScore {
    pub cycle: u32,
    /// Longest continuous hiss above the gate, seconds.
    pub sustained_secs: f32,
    /// Loudness wobble (std dev, dB) over the steady part of the hiss.
    pub loudness_sd_db: f32,
    pub duration_score: f32,
    pub steadiness_score: f32,
    pub score: f32,
}

/// Result of a breathing session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BreathingResult {
    pub plan: BreathingPlan,
    pub gate_db: f32,
    pub exhales: Vec<ExhaleScore>,
    pub longest_secs: f32,
    pub mean_sd_db: f32,
    pub duration_score: f32,
    pub steadiness_score: f32,
    pub overall_score: f32,
    pub completed: bool,
}

/// Longest run of frames at or above `gate_db`, bridging gaps up to `max_gap` seconds.
/// Returns the frames of that run.
fn longest_run(frames: &[Frame], gate_db: f32, max_gap: f32) -> Vec<Frame> {
    let mut best: Vec<Frame> = Vec::new();
    let mut cur: Vec<Frame> = Vec::new();
    let mut last_loud: Option<f32> = None;
    for f in frames {
        if f.db >= gate_db {
            if let Some(t) = last_loud
                && f.t - t > max_gap
            {
                if span(&cur) > span(&best) {
                    best = std::mem::take(&mut cur);
                } else {
                    cur.clear();
                }
            }
            cur.push(*f);
            last_loud = Some(f.t);
        }
    }
    if span(&cur) > span(&best) { cur } else { best }
}

fn span(frames: &[Frame]) -> f32 {
    match (frames.first(), frames.last()) {
        (Some(a), Some(b)) => b.t - a.t,
        _ => 0.0,
    }
}

/// Score a breathing session. `exhales[i]` holds the frames recorded during the
/// exhale phase of cycle `i`.
///
/// Per exhale: *duration* is the longest continuous hiss relative to the planned
/// exhale; *steadiness* is how little the loudness wobbles after the first
/// ~0.4 s onset (`100 − 12·sd_dB`). The exhale scores 60 % duration + 40 % steadiness.
pub fn analyze_breathing(
    exhales: &[Vec<Frame>],
    plan: BreathingPlan,
    gate_db: f32,
) -> BreathingResult {
    let mut scores = Vec::new();
    for (i, frames) in exhales.iter().enumerate() {
        let run = longest_run(frames, gate_db, 0.3);
        let sustained = if run.len() >= 2 {
            span(&run) + hop_of(frames)
        } else {
            0.0
        };
        let steady: Vec<f32> = match run.first() {
            Some(first) if sustained > 1.0 => run
                .iter()
                .filter(|f| f.t - first.t >= 0.4)
                .map(|f| f.db)
                .collect(),
            _ => run.iter().map(|f| f.db).collect(),
        };
        let sd = std_dev(&steady);
        let duration_score = if plan.exhale_secs > 0.0 {
            clamp100(100.0 * sustained / plan.exhale_secs)
        } else {
            0.0
        };
        let steadiness_score = if sustained > 0.0 {
            clamp100(100.0 - 12.0 * sd)
        } else {
            0.0
        };
        scores.push(ExhaleScore {
            cycle: i as u32,
            sustained_secs: sustained,
            loudness_sd_db: sd,
            duration_score,
            steadiness_score,
            score: 0.6 * duration_score + 0.4 * steadiness_score,
        });
    }
    let n = plan.cycles.max(scores.len() as u32).max(1) as f32;
    let overall = scores.iter().map(|s| s.score).sum::<f32>() / n;
    let duration = scores.iter().map(|s| s.duration_score).sum::<f32>() / n;
    let steadiness = scores.iter().map(|s| s.steadiness_score).sum::<f32>() / n;
    let good = scores
        .iter()
        .filter(|s| s.sustained_secs >= 0.5 * plan.exhale_secs)
        .count() as u32;
    BreathingResult {
        plan,
        gate_db,
        longest_secs: scores.iter().map(|s| s.sustained_secs).fold(0.0, f32::max),
        mean_sd_db: mean(
            &scores
                .iter()
                .filter(|s| s.sustained_secs > 0.0)
                .map(|s| s.loudness_sd_db)
                .collect::<Vec<_>>(),
        ),
        exhales: scores,
        duration_score: duration,
        steadiness_score: steadiness,
        overall_score: overall,
        completed: good * 2 >= plan.cycles.max(1),
    }
}

// ---------------------------------------------------------------------------------
// Shared "hold a note" statistics (humming)
// ---------------------------------------------------------------------------------

/// How well a voiced stretch stayed on a target pitch.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PitchHold {
    pub voiced_secs: f32,
    pub median_hz: f32,
    pub lowest_hz: f32,
    pub highest_hz: f32,
    /// Std dev of pitch (cents) around its own mean, ignoring glitch frames.
    pub sd_cents: f32,
    pub mean_abs_cents: f32,
    /// Fraction of voiced frames within ±50 cents of the target.
    pub on_target: f32,
    /// Fraction within ±25 cents.
    pub tight: f32,
}

/// Summarise how steadily `frames` held `target_hz`. `fold_octaves` forgives
/// singing the right note in a different octave. `None` if fewer than 3 voiced frames.
pub fn pitch_hold(frames: &[Frame], target_hz: f32, fold_octaves: bool) -> Option<PitchHold> {
    let mut hzs: Vec<f32> = frames
        .iter()
        .filter_map(|f| f.hz)
        .filter(|h| *h > 0.0)
        .collect();
    if hzs.len() < 3 {
        return None;
    }
    let err = |hz: f32| {
        let c = cents_between(target_hz, hz);
        if fold_octaves { fold_octave(c) } else { c }
    };
    let cents: Vec<f32> = hzs.iter().map(|h| err(*h)).collect();
    let mut sorted = cents.clone();
    sorted.sort_by(f32::total_cmp);
    let median_c = percentile_sorted(&sorted, 0.5);
    let near: Vec<f32> = cents
        .iter()
        .copied()
        .filter(|c| (c - median_c).abs() <= 300.0)
        .collect();
    let n = cents.len() as f32;
    hzs.sort_by(f32::total_cmp);
    Some(PitchHold {
        voiced_secs: cents.len() as f32 * hop_of(frames),
        median_hz: percentile_sorted(&hzs, 0.5),
        lowest_hz: percentile_sorted(&hzs, 0.05),
        highest_hz: percentile_sorted(&hzs, 0.95),
        sd_cents: std_dev(&near),
        mean_abs_cents: cents.iter().map(|c| c.abs()).sum::<f32>() / n,
        on_target: cents.iter().filter(|c| c.abs() <= 50.0).count() as f32 / n,
        tight: cents.iter().filter(|c| c.abs() <= 25.0).count() as f32 / n,
    })
}

// ---------------------------------------------------------------------------------
// Humming / buzz
// ---------------------------------------------------------------------------------

/// Result of a humming attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumResult {
    pub target_hz: f32,
    pub duration_secs: f32,
    pub hold: PitchHold,
    /// Std dev of loudness (dB) over the middle of the hum.
    pub loudness_sd_db: f32,
    /// Mean singer's-formant ratio (dB), if any frame had one.
    pub ring_db: Option<f32>,
    /// Mean harmonic-to-noise ratio (dB).
    pub hnr_db: Option<f32>,
    /// Mean resonance estimate (0–100); see [`crate::spectrum`] for the caveats.
    pub resonance_score: Option<f32>,
    pub stability_score: f32,
    pub target_score: f32,
    pub steadiness_score: f32,
    /// Mean of stability, target and steadiness (resonance is reported separately).
    pub overall_score: f32,
    pub completed: bool,
}

/// Score a hum on `target_hz`. `None` if nothing was voiced.
pub fn analyze_hum(frames: &[Frame], target_hz: f32, planned_secs: f32) -> Option<HumResult> {
    let hold = pitch_hold(frames, target_hz, true)?;
    let voiced: Vec<&Frame> = frames.iter().filter(|f| f.hz.is_some()).collect();
    let trim = voiced.len() / 10; // ignore the onset and the fade-out
    let middle = &voiced[trim..voiced.len() - trim];
    let db: Vec<f32> = middle.iter().map(|f| f.db).collect();
    let sd_db = std_dev(&db);
    let opt_mean = |f: &dyn Fn(&Frame) -> Option<f32>| {
        let v: Vec<f32> = voiced.iter().filter_map(|x| f(x)).collect();
        (!v.is_empty()).then(|| mean(&v))
    };
    let res_frames: Vec<f32> = voiced.iter().filter_map(|f| f.resonance()).collect();
    let stability = clamp100(100.0 - 2.0 * hold.sd_cents);
    let target = clamp100(100.0 * hold.on_target);
    let steadiness = clamp100(100.0 - 10.0 * sd_db);
    Some(HumResult {
        target_hz,
        duration_secs: span(frames),
        hold,
        loudness_sd_db: sd_db,
        ring_db: opt_mean(&|f| f.ring_db),
        hnr_db: opt_mean(&|f| f.hnr_db),
        resonance_score: (!res_frames.is_empty()).then(|| mean(&res_frames)),
        stability_score: stability,
        target_score: target,
        steadiness_score: steadiness,
        overall_score: (stability + target + steadiness) / 3.0,
        completed: hold.voiced_secs >= (0.6 * planned_secs).max(2.0),
    })
}

// ---------------------------------------------------------------------------------
// Lip trill / siren glides
// ---------------------------------------------------------------------------------

/// A target pitch contour: keyframes of `(fraction of duration, semitones above the start note)`,
/// eased smoothly between keyframes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contour {
    pub name: &'static str,
    pub points: &'static [(f32, f32)],
    /// Default duration in seconds.
    pub secs: f32,
}

/// Built-in glides.
pub const CONTOURS: [Contour; 4] = [
    Contour {
        name: "Fifth up and back",
        points: &[(0.0, 0.0), (0.5, 7.0), (1.0, 0.0)],
        secs: 8.0,
    },
    Contour {
        name: "Octave siren",
        points: &[(0.0, 0.0), (0.5, 12.0), (1.0, 0.0)],
        secs: 10.0,
    },
    Contour {
        name: "Fifth down and back",
        points: &[(0.0, 0.0), (0.5, -7.0), (1.0, 0.0)],
        secs: 8.0,
    },
    Contour {
        name: "Slow rise (octave)",
        points: &[(0.0, 0.0), (1.0, 12.0)],
        secs: 8.0,
    },
];

impl Contour {
    /// Semitones above the start note at `frac` (0..=1) of the way through.
    pub fn semitones_at(&self, frac: f32) -> f32 {
        let f = frac.clamp(0.0, 1.0);
        let pts = self.points;
        if pts.is_empty() {
            return 0.0;
        }
        for w in pts.windows(2) {
            let ((t0, v0), (t1, v1)) = (w[0], w[1]);
            if f <= t1 {
                let u = if t1 > t0 { (f - t0) / (t1 - t0) } else { 1.0 };
                let eased = 0.5 - 0.5 * (std::f32::consts::PI * u.clamp(0.0, 1.0)).cos();
                return v0 + (v1 - v0) * eased;
            }
        }
        pts[pts.len() - 1].1
    }

    /// Target frequency `frac` of the way through, for a contour starting on `start_hz`.
    pub fn hz_at(&self, start_hz: f32, frac: f32) -> f32 {
        midi_to_hz(hz_to_midi(start_hz) + self.semitones_at(frac))
    }

    /// Lowest and highest semitone offsets of the contour.
    pub fn range(&self) -> (f32, f32) {
        let lo = self.points.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        let hi = self.points.iter().map(|p| p.1).fold(f32::MIN, f32::max);
        (lo, hi)
    }
}

/// Result of a lip-trill / siren attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrillResult {
    pub contour: String,
    pub start_hz: f32,
    pub secs: f32,
    /// Fraction of the glide's time with a detected pitch.
    pub voiced_ratio: f32,
    /// Mean |error| against the contour, cents (octave-forgiving).
    pub mean_abs_cents_error: f32,
    /// Fraction of voiced frames within ±100 cents of the contour.
    pub on_contour_ratio: f32,
    /// Fraction of voiced steps that jumped more than 1.5 semitones (breaks/cracks).
    pub jump_ratio: f32,
    pub lowest_hz: f32,
    pub highest_hz: f32,
    pub tracking_score: f32,
    pub coverage_score: f32,
    pub smoothness_score: f32,
    pub overall_score: f32,
    pub completed: bool,
}

/// Score a glide. `frames` must have `t` measured from the start of the contour
/// (frames outside `0..secs` are ignored). Errors are octave-forgiving.
pub fn analyze_trill(
    frames: &[Frame],
    start_hz: f32,
    contour: &Contour,
    secs: f32,
) -> Option<TrillResult> {
    analyze_glide(frames, start_hz, contour, secs, 1.0, true)
}

/// [`analyze_trill`] with the pattern's semitones multiplied by `scale`, and a
/// choice of whether singing an octave away is forgiven (`fold_octaves`).
pub fn analyze_glide(
    frames: &[Frame],
    start_hz: f32,
    contour: &Contour,
    secs: f32,
    scale: f32,
    fold_octaves: bool,
) -> Option<TrillResult> {
    let secs = secs.max(0.5);
    let inside: Vec<&Frame> = frames
        .iter()
        .filter(|f| f.t >= 0.0 && f.t <= secs)
        .collect();
    let voiced: Vec<(f32, f32)> = inside
        .iter()
        .filter_map(|f| f.hz.map(|h| (f.t, h)))
        .collect();
    if voiced.len() < 5 || inside.is_empty() {
        return None;
    }
    let errs: Vec<f32> = voiced
        .iter()
        .map(|(t, hz)| {
            let semitones = contour.semitones_at(t / secs) * scale;
            let target = midi_to_hz(hz_to_midi(start_hz) + semitones);
            let cents = cents_between(target, *hz);
            if fold_octaves {
                fold_octave(cents)
            } else {
                cents
            }
        })
        .collect();
    let mean_abs = errs.iter().map(|e| e.abs()).sum::<f32>() / errs.len() as f32;
    let on = errs.iter().filter(|e| e.abs() <= 100.0).count() as f32 / errs.len() as f32;

    // Pitch steps between consecutive voiced frames (no big time gap).
    let mut steps = 0;
    let mut jumps = 0;
    for w in voiced.windows(2) {
        if w[1].0 - w[0].0 < 0.08 {
            steps += 1;
            if (hz_to_midi(w[1].1) - hz_to_midi(w[0].1)).abs() > 1.5 {
                jumps += 1;
            }
        }
    }
    let jump_ratio = if steps > 0 {
        jumps as f32 / steps as f32
    } else {
        1.0
    };

    let hop = hop_of(frames).max(1e-3);
    let expected_frames = secs / hop;
    let voiced_ratio = (voiced.len() as f32 / expected_frames).clamp(0.0, 1.0);
    let mut hz_sorted: Vec<f32> = voiced.iter().map(|v| v.1).collect();
    hz_sorted.sort_by(f32::total_cmp);

    let tracking = clamp100(0.5 * 100.0 * on + 0.5 * (100.0 - mean_abs / 3.0));
    let coverage = clamp100(100.0 * voiced_ratio / 0.85);
    let smooth = clamp100(100.0 - 800.0 * jump_ratio);
    Some(TrillResult {
        contour: contour.name.to_owned(),
        start_hz,
        secs,
        voiced_ratio,
        mean_abs_cents_error: mean_abs,
        on_contour_ratio: on,
        jump_ratio,
        lowest_hz: percentile_sorted(&hz_sorted, 0.05),
        highest_hz: percentile_sorted(&hz_sorted, 0.95),
        tracking_score: tracking,
        coverage_score: coverage,
        smoothness_score: smooth,
        overall_score: 0.5 * tracking + 0.25 * coverage + 0.25 * smooth,
        completed: voiced_ratio >= 0.5,
    })
}

// ---------------------------------------------------------------------------------
// Pitch matching game (ear training)
// ---------------------------------------------------------------------------------

/// Live state of one matching round.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MatchStatus {
    /// Not on the note.
    Searching,
    /// On the note for `progress` (0..1) of the required hold.
    Holding(f32),
    /// Held long enough.
    Hit,
}

/// Tracks one round of "sing the note you hear".
#[derive(Debug, Clone)]
pub struct MatchTracker {
    pub target_hz: f32,
    pub tolerance_cents: f32,
    pub hold_secs: f32,
    pub fold_octaves: bool,
    started: Option<f32>,
    run_start: Option<f32>,
    hit_at: Option<f32>,
    err_sum: f32,
    err_n: u32,
}

/// What happened in a finished round.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RoundOutcome {
    pub target_hz: f32,
    pub hit: bool,
    /// Seconds from the start of singing until the note was locked, if hit.
    pub time_to_hit: Option<f32>,
    /// Mean |error| over the stretch that locked on (or the last in-tune stretch), cents.
    pub mean_abs_cents: f32,
}

impl MatchTracker {
    /// A round for `target_hz`: lock on by staying within ±`tolerance_cents` for `hold_secs`.
    pub fn new(target_hz: f32, tolerance_cents: f32, hold_secs: f32, fold_octaves: bool) -> Self {
        Self {
            target_hz,
            tolerance_cents,
            hold_secs,
            fold_octaves,
            started: None,
            run_start: None,
            hit_at: None,
            err_sum: 0.0,
            err_n: 0,
        }
    }

    /// Feed one frame (timestamps just need to be increasing).
    pub fn push(&mut self, f: &Frame) -> MatchStatus {
        let started = *self.started.get_or_insert(f.t);
        if let Some(t) = self.hit_at {
            let _ = t;
            return MatchStatus::Hit;
        }
        let Some(hz) = f.hz else {
            self.break_run();
            return MatchStatus::Searching;
        };
        let mut c = cents_between(self.target_hz, hz);
        if self.fold_octaves {
            c = fold_octave(c);
        }
        if c.abs() <= self.tolerance_cents {
            // Accuracy is judged on the stretch that locked on, not on the approach.
            self.err_sum += c.abs();
            self.err_n += 1;
            let rs = *self.run_start.get_or_insert(f.t);
            let held = f.t - rs;
            if held >= self.hold_secs {
                self.hit_at = Some(f.t - started);
                return MatchStatus::Hit;
            }
            MatchStatus::Holding((held / self.hold_secs).clamp(0.0, 1.0))
        } else {
            self.break_run();
            MatchStatus::Searching
        }
    }

    /// Forget the in-tune stretch so far: a hold and its accuracy never span a gap.
    fn break_run(&mut self) {
        self.run_start = None;
        self.err_sum = 0.0;
        self.err_n = 0;
    }

    /// Whether the note has been locked.
    pub fn is_hit(&self) -> bool {
        self.hit_at.is_some()
    }

    /// Close the round and report what happened.
    pub fn outcome(&self) -> RoundOutcome {
        RoundOutcome {
            target_hz: self.target_hz,
            hit: self.hit_at.is_some(),
            time_to_hit: self.hit_at,
            mean_abs_cents: if self.err_n > 0 {
                self.err_sum / self.err_n as f32
            } else {
                0.0
            },
        }
    }
}

/// Result of a whole matching game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchResult {
    pub rounds: Vec<RoundOutcome>,
    pub hits: u32,
    pub mean_time_to_hit: Option<f32>,
    pub mean_abs_cents: f32,
    pub points: Vec<f32>,
    pub overall_score: f32,
    pub completed: bool,
}

/// Points for one round: a miss is 0; a hit is 100 minus 8 per second it took
/// (never below 40) minus half the average error in cents (never below 0).
pub fn round_points(o: &RoundOutcome) -> f32 {
    match o.time_to_hit {
        Some(t) if o.hit => clamp100((100.0 - 8.0 * t).max(40.0) - 0.5 * o.mean_abs_cents),
        _ => 0.0,
    }
}

/// Score a finished game (the overall score is the mean of the round points).
pub fn analyze_match(rounds: &[RoundOutcome]) -> Option<MatchResult> {
    if rounds.is_empty() {
        return None;
    }
    let points: Vec<f32> = rounds.iter().map(round_points).collect();
    let hits = rounds.iter().filter(|r| r.hit).count() as u32;
    let times: Vec<f32> = rounds.iter().filter_map(|r| r.time_to_hit).collect();
    Some(MatchResult {
        rounds: rounds.to_vec(),
        hits,
        mean_time_to_hit: (!times.is_empty()).then(|| mean(&times)),
        mean_abs_cents: mean(&rounds.iter().map(|r| r.mean_abs_cents).collect::<Vec<_>>()),
        overall_score: mean(&points),
        points,
        completed: hits * 2 >= rounds.len() as u32,
    })
}

// ---------------------------------------------------------------------------------
// Calibration
// ---------------------------------------------------------------------------------

/// Result of measuring room/microphone noise.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NoiseCalibration {
    /// Median loudness of the quiet room, dBFS.
    pub noise_floor_db: f32,
    /// Loudness gate derived from it, dBFS: sound quieter than this isn't "voice".
    pub gate_db: f32,
    /// Loudest 5 % of the measurement, dBFS (a hint that the room isn't quiet).
    pub peak_db: f32,
}

/// Derive a gate from the loudness of frames recorded in silence:
/// `gate = clamp(95th percentile + 8 dB, −70, −25)`.
pub fn calibrate_noise(frames: &[Frame]) -> Option<NoiseCalibration> {
    let mut db: Vec<f32> = frames
        .iter()
        .map(|f| f.db)
        .filter(|d| d.is_finite())
        .collect();
    if db.len() < 10 {
        return None;
    }
    db.sort_by(f32::total_cmp);
    let p95 = percentile_sorted(&db, 0.95);
    Some(NoiseCalibration {
        noise_floor_db: percentile_sorted(&db, 0.5),
        gate_db: (p95 + 8.0).clamp(-70.0, -25.0),
        peak_db: p95,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOP: f32 = 0.0107;

    fn frames_from(secs: f32, mut f: impl FnMut(f32) -> Option<(f32, f32)>) -> Vec<Frame> {
        let n = (secs / HOP) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 * HOP;
                match f(t) {
                    Some((hz, db)) => Frame::voiced(t, hz, db),
                    None => Frame::unvoiced(t, -90.0),
                }
            })
            .collect()
    }

    fn near(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn octave_folding() {
        assert!(near(fold_octave(1200.0), 0.0, 1e-3));
        assert!(near(fold_octave(-1200.0), 0.0, 1e-3));
        assert!(near(fold_octave(1250.0), 50.0, 1e-3));
        assert!(near(fold_octave(-1150.0), 50.0, 1e-3));
        assert!(near(fold_octave(700.0), -500.0, 1e-3));
        assert!(near(fold_octave(600.0), 600.0, 1e-3));
        for c in (-5000..5000).step_by(37) {
            let f = fold_octave(c as f32);
            assert!((-600.0..=600.0).contains(&f), "{c} -> {f}");
        }
    }

    // ---- breathing --------------------------------------------------------------

    #[test]
    fn pacer_walks_through_phases() {
        let plan = BreathingPlan {
            inhale_secs: 4.0,
            hold_secs: 2.0,
            exhale_secs: 8.0,
            cycles: 2,
        };
        assert_eq!(plan.total_secs(), 28.0);
        let s = plan.state_at(0.0).unwrap();
        assert_eq!((s.cycle, s.phase), (0, BreathPhase::Inhale));
        assert!(near(s.progress, 0.0, 1e-6) && near(s.remaining, 4.0, 1e-6));
        let s = plan.state_at(5.0).unwrap();
        assert_eq!((s.cycle, s.phase), (0, BreathPhase::Hold));
        assert!(near(s.progress, 0.5, 1e-6));
        let s = plan.state_at(10.0).unwrap();
        assert_eq!(s.phase, BreathPhase::Exhale);
        assert!(near(s.remaining, 4.0, 1e-5));
        assert_eq!(plan.state_at(14.5).unwrap().cycle, 1);
        assert!(plan.state_at(28.0).is_none());
        assert!(plan.state_at(-1.0).is_none());
        assert!(plan.state_at(f32::NAN).is_none());
        assert_eq!(plan.exhale_window(1), (20.0, 28.0));
        let degenerate = BreathingPlan {
            inhale_secs: 0.0,
            hold_secs: 0.0,
            exhale_secs: 0.0,
            cycles: 3,
        };
        assert!(degenerate.state_at(0.0).is_none());
    }

    fn exhale(len: f32, level: f32, wobble: f32) -> Vec<Frame> {
        frames_from(10.0, |t| {
            if t < len {
                Some((0.0, level + wobble * (t * 9.0).sin()))
            } else {
                None
            }
        })
        .into_iter()
        .map(|mut f| {
            f.hz = None; // a hiss is unvoiced
            if f.db < -80.0 {
                f.db = -80.0;
            }
            f
        })
        .collect()
    }

    #[test]
    fn long_steady_hiss_scores_high_and_short_wobbly_low() {
        let plan = BreathingPlan {
            inhale_secs: 4.0,
            hold_secs: 2.0,
            exhale_secs: 10.0,
            cycles: 2,
        };
        let good = analyze_breathing(
            &[exhale(9.5, -30.0, 0.3), exhale(9.0, -30.0, 0.3)],
            plan,
            -50.0,
        );
        assert!(good.overall_score > 80.0, "{good:?}");
        assert!(good.completed);
        assert!(good.longest_secs > 9.0);
        let bad = analyze_breathing(
            &[exhale(3.0, -30.0, 6.0), exhale(2.0, -30.0, 6.0)],
            plan,
            -50.0,
        );
        assert!(bad.overall_score < good.overall_score - 40.0, "{bad:?}");
        assert!(!bad.completed);
        assert!(bad.mean_sd_db > 3.0);
    }

    #[test]
    fn missing_cycles_count_as_zero_and_quiet_hiss_is_gated_out() {
        let plan = BreathingPlan::default();
        let one = analyze_breathing(&[exhale(9.0, -30.0, 0.2)], plan, -50.0);
        // 4 planned cycles but only one performed: the other three score 0.
        assert!(one.overall_score < 25.0, "{}", one.overall_score);
        assert!(!one.completed);
        let quiet = analyze_breathing(&[exhale(9.0, -60.0, 0.2)], plan, -50.0);
        assert_eq!(quiet.overall_score, 0.0);
        assert_eq!(quiet.longest_secs, 0.0);
        let none = analyze_breathing(&[], plan, -50.0);
        assert_eq!(none.overall_score, 0.0);
    }

    #[test]
    fn short_dropouts_are_bridged_but_long_ones_split_the_hiss() {
        let plan = BreathingPlan {
            inhale_secs: 1.0,
            hold_secs: 0.0,
            exhale_secs: 8.0,
            cycles: 1,
        };
        let bridged = frames_from(8.0, |t| {
            if (3.0..3.2).contains(&t) {
                None
            } else {
                Some((0.0, -30.0))
            }
        });
        let r = analyze_breathing(
            &[bridged
                .iter()
                .map(|f| {
                    let mut f = *f;
                    f.hz = None;
                    f
                })
                .collect()],
            plan,
            -50.0,
        );
        assert!(r.longest_secs > 7.0, "{}", r.longest_secs);
        let split = frames_from(8.0, |t| {
            if (3.0..4.0).contains(&t) {
                None
            } else {
                Some((0.0, -30.0))
            }
        });
        let r = analyze_breathing(&[split], plan, -50.0);
        assert!(r.longest_secs < 4.5, "{}", r.longest_secs);
    }

    // ---- pitch hold & humming ---------------------------------------------------

    #[test]
    fn pitch_hold_octave_folding_and_glitches() {
        let target = 220.0;
        let steady = frames_from(3.0, |_| Some((440.0, -30.0))); // an octave up
        let strict = pitch_hold(&steady, target, false).unwrap();
        assert!(strict.on_target < 0.01);
        let folded = pitch_hold(&steady, target, true).unwrap();
        assert!(
            folded.on_target > 0.99 && folded.mean_abs_cents < 1.0,
            "{folded:?}"
        );
        let mut glitchy = steady.clone();
        glitchy[50].hz = Some(55.0);
        glitchy[60].hz = Some(330.0);
        let g = pitch_hold(&glitchy, target, true).unwrap();
        assert!(g.sd_cents < 5.0, "{g:?}");
        assert!(pitch_hold(&steady[..2], target, true).is_none());
    }

    fn hum(hz: f32, wobble_cents: f32, db_wobble: f32, ring: Option<f32>) -> Vec<Frame> {
        frames_from(6.0, |t| {
            Some((
                hz * 2f32.powf(wobble_cents * (t * 5.5 * std::f32::consts::TAU).sin() / 1200.0),
                -30.0 + db_wobble * (t * 3.0).sin(),
            ))
        })
        .into_iter()
        .map(|mut f| {
            f.ring_db = ring;
            f.hnr_db = ring.map(|_| 20.0);
            f
        })
        .collect()
    }

    #[test]
    fn steady_on_target_hum_beats_a_wobbly_flat_one() {
        let target = 196.0;
        let good = analyze_hum(&hum(target, 5.0, 0.3, Some(-12.0)), target, 6.0).unwrap();
        assert!(good.overall_score > 85.0, "{good:?}");
        assert!(good.completed);
        assert!(good.resonance_score.unwrap() > 70.0, "{good:?}");
        let bad = analyze_hum(&hum(target * 0.93, 40.0, 5.0, Some(-34.0)), target, 6.0).unwrap();
        assert!(bad.overall_score < 40.0, "{bad:?}");
        assert!(bad.resonance_score.unwrap() < good.resonance_score.unwrap());
        let no_spectrum = analyze_hum(&hum(target, 5.0, 0.3, None), target, 6.0).unwrap();
        assert!(no_spectrum.resonance_score.is_none() && no_spectrum.ring_db.is_none());
        assert!(analyze_hum(&frames_from(2.0, |_| None), target, 4.0).is_none());
    }

    // ---- contours & trills ------------------------------------------------------

    #[test]
    fn contour_shapes() {
        let c = &CONTOURS[0];
        assert!(near(c.semitones_at(0.0), 0.0, 1e-5));
        assert!(near(c.semitones_at(0.5), 7.0, 1e-4));
        assert!(near(c.semitones_at(1.0), 0.0, 1e-4));
        assert!(near(c.semitones_at(0.25), 3.5, 1e-3), "eased midpoint");
        assert!(near(c.semitones_at(-3.0), 0.0, 1e-5) && near(c.semitones_at(9.0), 0.0, 1e-4));
        assert!(near(
            c.hz_at(220.0, 0.5),
            220.0 * 2f32.powf(7.0 / 12.0),
            0.05
        ));
        assert_eq!(CONTOURS[2].range(), (-7.0, 0.0));
        assert_eq!(CONTOURS[1].range(), (0.0, 12.0));
        // Monotone on the rising half.
        let mut prev = -1.0;
        for i in 0..=50 {
            let v = c.semitones_at(i as f32 / 100.0);
            assert!(v >= prev);
            prev = v;
        }
        let empty = Contour {
            name: "e",
            points: &[],
            secs: 1.0,
        };
        assert_eq!(empty.semitones_at(0.3), 0.0);
    }

    fn glide(start: f32, c: &Contour, secs: f32, offset_cents: f32, jitter: f32) -> Vec<Frame> {
        frames_from(secs, |t| {
            let hz = c.hz_at(start, t / secs)
                * 2f32.powf((offset_cents + jitter * (t * 40.0).sin()) / 1200.0);
            Some((hz, -30.0))
        })
    }

    #[test]
    fn following_the_contour_scores_well_and_ignoring_it_scores_badly() {
        let c = &CONTOURS[0];
        let start = 196.0;
        let good = analyze_trill(&glide(start, c, 8.0, 10.0, 15.0), start, c, 8.0).unwrap();
        assert!(good.overall_score > 90.0, "{good:?}");
        assert!(good.completed && good.on_contour_ratio > 0.99);
        // An octave off is forgiven.
        let octave = analyze_trill(&glide(start * 2.0, c, 8.0, 0.0, 0.0), start, c, 8.0).unwrap();
        assert!(octave.tracking_score > 95.0, "{octave:?}");
        // Holding one note instead of gliding tracks poorly.
        let flat = frames_from(8.0, |_| Some((start, -30.0)));
        let flat = analyze_trill(&flat, start, c, 8.0).unwrap();
        assert!(flat.tracking_score < good.tracking_score - 25.0, "{flat:?}");
        assert!(flat.on_contour_ratio < 0.7);
    }

    #[test]
    fn breaks_and_silence_lower_smoothness_and_coverage() {
        let c = &CONTOURS[3];
        let start = 130.0;
        let mut f = glide(start, c, 8.0, 0.0, 0.0);
        // Cracks: every 20th frame jumps 5 semitones.
        for (i, fr) in f.iter_mut().enumerate() {
            if i % 20 == 0 {
                fr.hz = fr.hz.map(|h| h * 2f32.powf(5.0 / 12.0));
            }
        }
        let cracked = analyze_trill(&f, start, c, 8.0).unwrap();
        assert!(cracked.smoothness_score < 30.0, "{cracked:?}");
        // Only the first third is voiced.
        let partial: Vec<Frame> = glide(start, c, 8.0, 0.0, 0.0)
            .into_iter()
            .map(|fr| {
                if fr.t < 2.5 {
                    fr
                } else {
                    Frame::unvoiced(fr.t, -90.0)
                }
            })
            .collect();
        let p = analyze_trill(&partial, start, c, 8.0).unwrap();
        assert!(p.coverage_score < 45.0 && !p.completed, "{p:?}");
        assert!(analyze_trill(&partial[..3], start, c, 8.0).is_none());
    }

    #[test]
    fn frames_outside_the_window_are_ignored() {
        let c = &CONTOURS[0];
        let mut f = glide(220.0, c, 4.0, 0.0, 0.0);
        let mut late = frames_from(3.0, |_| Some((60.0, -30.0)));
        for fr in &mut late {
            fr.t += 4.5;
        }
        f.extend(late);
        let r = analyze_trill(&f, 220.0, c, 4.0).unwrap();
        assert!(r.tracking_score > 95.0, "{r:?}");
    }

    // ---- pitch match ------------------------------------------------------------

    #[test]
    fn match_tracker_locks_after_the_hold_and_resets_on_drift() {
        let mut m = MatchTracker::new(220.0, 35.0, 0.5, true);
        let hop = 0.01;
        let mut t = 0.0;
        let mut feed = |m: &mut MatchTracker, hz: Option<f32>, secs: f32| {
            let mut last = MatchStatus::Searching;
            let end = t + secs;
            while t < end {
                last = m.push(&match hz {
                    Some(h) => Frame::voiced(t, h, -30.0),
                    None => Frame::unvoiced(t, -90.0),
                });
                t += hop;
            }
            last
        };
        assert_eq!(feed(&mut m, None, 0.3), MatchStatus::Searching);
        assert_eq!(feed(&mut m, Some(300.0), 0.5), MatchStatus::Searching);
        match feed(&mut m, Some(222.0), 0.3) {
            MatchStatus::Holding(p) => assert!(p > 0.4 && p < 0.9, "{p}"),
            s => panic!("{s:?}"),
        }
        // Drifting off resets the hold.
        assert_eq!(feed(&mut m, Some(260.0), 0.2), MatchStatus::Searching);
        assert!(!m.is_hit());
        assert_eq!(feed(&mut m, Some(219.0), 0.7), MatchStatus::Hit);
        let o = m.outcome();
        assert!(
            o.hit && o.time_to_hit.unwrap() > 1.0 && o.time_to_hit.unwrap() < 2.5,
            "{o:?}"
        );
        // Stays hit afterwards.
        assert_eq!(feed(&mut m, Some(500.0), 0.2), MatchStatus::Hit);
    }

    #[test]
    fn octave_match_counts_only_when_allowed() {
        for (fold, expect) in [(true, true), (false, false)] {
            let mut m = MatchTracker::new(220.0, 35.0, 0.3, fold);
            for i in 0..100 {
                m.push(&Frame::voiced(i as f32 * 0.01, 440.0, -30.0));
            }
            assert_eq!(m.is_hit(), expect, "fold={fold}");
        }
    }

    #[test]
    fn match_scoring() {
        let hit = |t: f32, c: f32| RoundOutcome {
            target_hz: 220.0,
            hit: true,
            time_to_hit: Some(t),
            mean_abs_cents: c,
        };
        let miss = RoundOutcome {
            target_hz: 220.0,
            hit: false,
            time_to_hit: None,
            mean_abs_cents: 300.0,
        };
        assert!(near(round_points(&hit(0.5, 10.0)), 91.0, 0.01));
        assert!(
            near(round_points(&hit(20.0, 0.0)), 40.0, 0.01),
            "slow hits floor at 40"
        );
        assert_eq!(round_points(&miss), 0.0);
        let r = analyze_match(&[hit(1.0, 10.0), hit(2.0, 20.0), miss, miss]).unwrap();
        assert_eq!(r.hits, 2);
        assert!(r.completed);
        assert!(near(r.mean_time_to_hit.unwrap(), 1.5, 1e-5));
        assert!(
            near(r.overall_score, (87.0 + 74.0) / 4.0, 0.01),
            "{}",
            r.overall_score
        );
        let bad = analyze_match(&[miss, miss, miss, hit(1.0, 0.0)]).unwrap();
        assert!(!bad.completed);
        assert!(analyze_match(&[]).is_none());
    }

    // ---- calibration ------------------------------------------------------------

    #[test]
    fn noise_calibration_sets_a_sensible_gate() {
        let quiet = frames_from(3.0, |t| Some((0.0, -62.0 + 2.0 * (t * 7.0).sin())));
        let c = calibrate_noise(&quiet).unwrap();
        assert!(near(c.noise_floor_db, -62.0, 2.0), "{c:?}");
        assert!(
            c.gate_db > c.noise_floor_db + 5.0 && c.gate_db < -45.0,
            "{c:?}"
        );
        // A very noisy room can't push the gate above -25 dB; a dead-silent one not below -70.
        let loud = frames_from(3.0, |_| Some((0.0, -10.0)));
        assert_eq!(calibrate_noise(&loud).unwrap().gate_db, -25.0);
        let silent = frames_from(3.0, |_| Some((0.0, -100.0)));
        assert_eq!(calibrate_noise(&silent).unwrap().gate_db, -70.0);
        assert!(calibrate_noise(&quiet[..5]).is_none());
    }

    #[test]
    fn match_accuracy_ignores_a_stretch_cut_short_by_silence() {
        let mut m = MatchTracker::new(220.0, 35.0, 0.3, false);
        // 30 cents sharp but too short to lock, a breath, then exactly on the note.
        let sharp = 220.0 * 2f32.powf(30.0 / 1200.0);
        for i in 0..20 {
            m.push(&Frame::voiced(i as f32 * 0.01, sharp, -20.0));
        }
        m.push(&Frame::unvoiced(0.2, -70.0));
        for i in 21..60 {
            m.push(&Frame::voiced(i as f32 * 0.01, 220.0, -20.0));
        }
        let o = m.outcome();
        assert!(o.hit);
        assert!(o.mean_abs_cents < 1.0, "{}", o.mean_abs_cents);
    }

    #[test]
    fn match_accuracy_ignores_the_slide_in() {
        let mut t = MatchTracker::new(220.0, 35.0, 0.3, false);
        // Approach from a fourth below, then settle exactly on the note.
        for i in 0..40 {
            t.push(&Frame::voiced(i as f32 * 0.01, 165.0, -20.0));
        }
        for i in 40..90 {
            t.push(&Frame::voiced(i as f32 * 0.01, 220.0, -20.0));
        }
        let o = t.outcome();
        assert!(o.hit);
        assert!(o.mean_abs_cents < 1.0, "{}", o.mean_abs_cents);
        assert!(round_points(&o) > 85.0, "{}", round_points(&o));
    }

    #[test]
    fn trill_coverage_does_not_count_audio_the_tracker_skipped() {
        use crate::analysis::Tracker;

        let sr = 48_000usize;
        let c = &CONTOURS[0];
        // A singer holds A3 for the first 3.8 s; the rest is silence.
        let wave: Vec<f32> = (0..sr * 8)
            .map(|i| {
                if i < sr * 19 / 5 {
                    0.2 * (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin()
                } else {
                    0.0
                }
            })
            .collect();

        let mut tracker = Tracker::new(sr as u32);
        let mut continuous = Vec::new();
        for chunk in wave.chunks(480) {
            continuous.extend(tracker.push(chunk));
        }

        // The same audio, but more than 3 s of it reaches the tracker at once: it skips
        // the oldest audio to catch up and leaves a gap in the timestamps.
        let mut tracker = Tracker::new(sr as u32);
        let mut skipped = Vec::new();
        for chunk in wave[..sr * 19 / 5].chunks(480) {
            skipped.extend(tracker.push(chunk));
        }
        skipped.extend(tracker.push(&wave[sr * 19 / 5..sr * 7]));
        for chunk in wave[sr * 7..].chunks(480) {
            skipped.extend(tracker.push(chunk));
        }
        assert!(
            skipped.windows(2).any(|w| w[1].t - w[0].t > 1.0),
            "the tracker should have skipped audio"
        );

        let a = analyze_trill(&continuous, 220.0, c, 8.0).unwrap();
        let b = analyze_trill(&skipped, 220.0, c, 8.0).unwrap();
        assert!(!a.completed && a.voiced_ratio < 0.5, "{a:?}");
        assert!(
            (a.voiced_ratio - b.voiced_ratio).abs() < 0.02,
            "continuous {a:?}, skipped {b:?}"
        );
        assert!(!b.completed, "{b:?}");

        let hold_a = pitch_hold(&continuous, 220.0, false).unwrap();
        let hold_b = pitch_hold(&skipped, 220.0, false).unwrap();
        assert!(
            (hold_a.voiced_secs - hold_b.voiced_secs).abs() < 0.1,
            "continuous {hold_a:?}, skipped {hold_b:?}"
        );
    }

    #[test]
    fn frame_interval_ignores_gaps_and_keeps_uniform_timing() {
        let uniform: Vec<Frame> = (0..100)
            .map(|i| Frame::voiced(i as f32 * HOP, 220.0, -20.0))
            .collect();
        let average = (uniform[99].t - uniform[0].t) / 99.0;
        assert_eq!(hop_of(&uniform), average);

        let gaps: Vec<Frame> = uniform
            .iter()
            .enumerate()
            .filter(|(i, _)| !(10..40).contains(i) && !(60..90).contains(i))
            .map(|(_, f)| *f)
            .collect();
        assert!(near(hop_of(&gaps), HOP, 1e-5));
        assert_eq!(hop_of(&[]), 0.0);
        assert_eq!(hop_of(&uniform[..1]), 0.0);
        // Two frames alone give no way to tell a gap from the usual interval.
        let two = [uniform[0], uniform[5]];
        assert_eq!(hop_of(&two), uniform[5].t - uniform[0].t);

        let c = &CONTOURS[0];
        let full = glide(220.0, c, 8.0, 0.0, 0.0);
        let partial: Vec<Frame> = full
            .iter()
            .copied()
            .filter(|f| f.t < 4.0 || f.t >= 6.0)
            .collect();
        let r = analyze_trill(&partial, 220.0, c, 8.0).unwrap();
        assert!(near(r.voiced_ratio, 0.75, 0.01), "{r:?}");
        assert!(r.coverage_score < 100.0, "{r:?}");
    }
}
