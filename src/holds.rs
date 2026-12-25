//! Judging the two control exercises: a long soft hold, and a swell and fade
//! on one note (messa di voce). Both work on how a comfortable note is sung and
//! never on reaching a new one. Every level here is compared with other levels
//! from the same breath, so no absolute loudness is claimed. The numbers are an
//! uncalibrated guide.

use serde::{Deserialize, Serialize};

use crate::analysis::{Frame, analyze_crescendo};
use crate::notes::{cents_between, midi_to_hz};
use crate::quality::{GOOD_PART, NoteReading, read_note};

/// Held time that earns the full length score. Longer holds still count
/// towards the singer's best.
pub const HOLD_GOOD_SECS: f32 = 5.0;
/// Level change, in dB, that counts as a real rise or fall. It is measured
/// between the first and last fifth of each half.
pub const MIN_SWING_DB: f32 = 5.0;
/// Shortest breath that can be judged as a swell and fade.
const MIN_SWELL_SECS: f32 = 3.0;
/// Longest dropout still counted as the same breath.
const BREATH_GAP_SECS: f32 = 0.2;
/// How straight the level change must be (correlation with time): this and
/// below scores nothing for smoothness, `EVEN_R` scores full.
const UNEVEN_R: f32 = 0.6;
const EVEN_R: f32 = 0.95;
/// Trimmed from each end of a breath, where the onset and release would
/// otherwise count as part of the swell.
const EDGE_SECS: f32 = 0.15;
/// Pitch is read as the mean of each stretch this long, which spans two to
/// three cycles of vibrato, so vibrato is not mistaken for drifting.
const PITCH_STRETCH_SECS: f32 = 0.5;

/// How a swell and fade went.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SwellReading {
    /// Level gained up to the loudest point, in dB.
    pub rise_db: f32,
    /// Level lost after it, in dB.
    pub fall_db: f32,
    /// 0–100: size and smoothness of the swell: the crescendo ramp score,
    /// capped by how even the climb was.
    pub rise: f32,
    /// 0–100: the same for the fade, scored backwards in time.
    pub fade: f32,
    /// 0–100: the pitch centre stayed put. Vibrato is not counted against it.
    pub pitch: f32,
    /// Distance between the highest and lowest pitch centre, in cents.
    pub drift_cents: f32,
}

impl SwellReading {
    /// Whether there was both a rise and a fall, each smooth, on a steady pitch.
    pub fn clean(&self) -> bool {
        self.rise_db >= MIN_SWING_DB
            && self.fall_db >= MIN_SWING_DB
            && self.rise >= GOOD_PART
            && self.fade >= GOOD_PART
            && self.pitch >= GOOD_PART
    }
}

/// Judge a soft hold of `midi`. Loudness is not scored at all.
pub fn read_hold(frames: &[Frame], midi: i32) -> NoteReading {
    read_note(frames, midi, HOLD_GOOD_SECS, None)
}

/// Whether a hold was steady and long enough to count as clean.
pub fn hold_is_clean(n: &NoteReading) -> bool {
    n.quality
        .is_some_and(|q| q.steadiness >= GOOD_PART && q.length >= 90.0)
}

/// The longest run of voiced frames, bridging short dropouts, without its
/// onset and release.
pub(crate) fn one_breath(frames: &[Frame]) -> &[Frame] {
    let mut best = (0..0, 0.0f32);
    let mut run: Option<(usize, usize)> = None;
    for (i, f) in frames.iter().enumerate() {
        if f.hz.is_none() {
            continue;
        }
        let first = match run {
            Some((first, last)) if f.t - frames[last].t <= BREATH_GAP_SECS => first,
            _ => i,
        };
        run = Some((first, i));
        if f.t - frames[first].t > best.1 {
            best = (first..i + 1, f.t - frames[first].t);
        }
    }
    let run = &frames[best.0];
    let (Some(first), Some(last)) = (run.first(), run.last()) else {
        return run;
    };
    let from = run.partition_point(|f| f.t < first.t + EDGE_SECS);
    let to = run.partition_point(|f| f.t <= last.t - EDGE_SECS);
    &run[from..to.max(from)]
}

/// Index of the loudest point, after smoothing over about a quarter second.
fn loudest(frames: &[Frame]) -> usize {
    let (mut from, mut to, mut sum) = (0, 0, 0.0f32);
    let mut best = (0, f32::MIN);
    for (i, f) in frames.iter().enumerate() {
        while to < frames.len() && frames[to].t <= f.t + 0.12 {
            sum += frames[to].db;
            to += 1;
        }
        while frames[from].t < f.t - 0.12 {
            sum -= frames[from].db;
            from += 1;
        }
        let mean = sum / (to - from) as f32;
        if mean > best.1 {
            best = (i, mean);
        }
    }
    best.0
}

/// Spread of the pitch centre over the breath, in cents.
fn drift(frames: &[Frame], target: f32) -> f32 {
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    let secs = frames.last().map_or(0.0, |f| f.t) - frames.first().map_or(0.0, |f| f.t);
    let stretches = (secs / PITCH_STRETCH_SECS).max(1.0);
    let len = (frames.len() as f32 / stretches).ceil() as usize;
    let mut cents = Vec::with_capacity(len);
    for part in frames.chunks(len.max(1)) {
        cents.clear();
        // Octave jumps of the tracker are not drifting.
        cents.extend(
            part.iter()
                .filter_map(|f| f.hz.map(|hz| cents_between(target, hz)))
                .filter(|c| c.abs() <= 300.0),
        );
        // A short tail would not average vibrato out.
        if cents.len() < len / 2 || cents.is_empty() {
            continue;
        }
        let mean = cents.iter().sum::<f32>() / cents.len() as f32;
        low = low.min(mean);
        high = high.max(mean);
    }
    (high - low).max(0.0)
}

/// Judge a swell and fade on `midi`. Each side of the loudest point is scored
/// by [`analyze_crescendo`], the fade played backwards. `None` if there was too
/// little voice, or it was not near that note in that octave.
pub fn read_swell(frames: &[Frame], midi: i32) -> Option<SwellReading> {
    let target = midi_to_hz(midi as f32);
    let breath = one_breath(frames);
    let (start, end) = (breath.first()?.t, breath.last()?.t);
    if end - start < MIN_SWELL_SECS {
        return None;
    }
    let whole = analyze_crescendo(breath, target, end - start)?;
    if cents_between(target, whole.median_hz).abs() > 100.0 {
        return None;
    }
    let peak = loudest(breath);
    let up = &breath[..=peak];
    let down: Vec<Frame> = breath[peak..]
        .iter()
        .rev()
        .map(|f| Frame { t: end - f.t, ..*f })
        .collect();
    // A side shorter than a second is not a swell or a fade.
    let side = |half: &[Frame]| {
        let secs = half.last()?.t - half.first()?.t;
        let r = analyze_crescendo(half, target, secs)?;
        // The ramp score alone lets a big but lurching change through.
        let even = (100.0 * (r.ramp_r - UNEVEN_R) / (EVEN_R - UNEVEN_R)).clamp(0.0, 100.0);
        (secs >= 1.0).then(|| ((r.end_db - r.start_db).max(0.0), r.ramp_score.min(even)))
    };
    let (rise_db, rise) = side(up).unwrap_or_default();
    let (fall_db, fade) = side(&down).unwrap_or_default();
    let drift_cents = drift(breath, target);
    let still = (100.0 * (55.0 - drift_cents) / 40.0).clamp(0.0, 100.0);
    Some(SwellReading {
        rise_db,
        fall_db,
        rise,
        fade,
        pitch: still,
        drift_cents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: i32 = 55;

    /// A note whose level and pitch offset follow the fraction through it.
    fn sung(secs: f32, db: impl Fn(f32) -> f32, cents: impl Fn(f32) -> f32) -> Vec<Frame> {
        (0..(secs * 100.0) as usize)
            .map(|i| {
                let t = i as f32 / 100.0;
                let midi = NOTE as f32 + cents(t / secs) / 100.0;
                Frame::voiced(t, midi_to_hz(midi), db(t / secs))
            })
            .collect()
    }

    fn arch(x: f32) -> f32 {
        -38.0 + 16.0 * (1.0 - (2.0 * x - 1.0).abs())
    }

    #[test]
    fn a_quiet_steady_hold_is_as_good_as_a_louder_one() {
        let quiet = read_hold(&sung(8.0, |_| -48.0, |_| 0.0), NOTE);
        let louder = read_hold(&sung(8.0, |_| -15.0, |_| 0.0), NOTE);
        assert!(hold_is_clean(&quiet), "{quiet:?}");
        assert_eq!(quiet.quality, louder.quality);
        assert!(quiet.quality.unwrap().loudness.is_none());
        assert!((quiet.held_secs - 8.0).abs() < 0.1);
    }

    #[test]
    fn shaky_short_or_wrong_octave_holds_are_not_clean() {
        let shaky = sung(8.0, |_| -30.0, |x| 48.0 * (x * 200.0).sin());
        assert!(!hold_is_clean(&read_hold(&shaky, NOTE)));
        assert!(!hold_is_clean(&read_hold(
            &sung(2.0, |_| -30.0, |_| 0.0),
            NOTE
        )));
        let octave_up = sung(8.0, |_| -30.0, |_| 1200.0);
        assert!(!read_hold(&octave_up, NOTE).touched());
        assert!(read_swell(&sung(8.0, arch, |_| 1200.0), NOTE).is_none());
    }

    #[test]
    fn a_smooth_swell_and_fade_is_clean_at_any_overall_level() {
        for offset in [-12.0, 0.0, 10.0] {
            let frames = sung(8.0, |x| arch(x) + offset, |_| 0.0);
            let r = read_swell(&frames, NOTE).expect("voiced");
            assert!(r.clean(), "{offset}: {r:?}");
        }
        // The loudest point need not be exactly half way.
        let late = |x: f32| -38.0 + 16.0 * if x < 0.65 { x / 0.65 } else { (1.0 - x) / 0.35 };
        assert!(read_swell(&sung(8.0, late, |_| 0.0), NOTE).unwrap().clean());
    }

    #[test]
    fn a_swell_needs_a_rise_and_a_fall() {
        let only_up = read_swell(&sung(8.0, |x| -38.0 + 16.0 * x, |_| 0.0), NOTE).unwrap();
        assert!(only_up.rise >= GOOD_PART && only_up.fall_db < MIN_SWING_DB);
        assert!(!only_up.clean(), "{only_up:?}");
        let only_down = read_swell(&sung(8.0, |x| -22.0 - 16.0 * x, |_| 0.0), NOTE).unwrap();
        assert!(!only_down.clean(), "{only_down:?}");
        let flat = read_swell(&sung(8.0, |_| -30.0, |_| 0.0), NOTE).unwrap();
        assert!(!flat.clean(), "{flat:?}");
    }

    #[test]
    fn vibrato_is_not_drift() {
        // 5.5 Hz, a quarter tone each way, over eight seconds.
        let vibrato = |x: f32| 45.0 * (std::f32::consts::TAU * 5.5 * 8.0 * x).sin();
        let r = read_swell(&sung(8.0, arch, vibrato), NOTE).unwrap();
        assert!(r.clean() && r.pitch >= 90.0, "{r:?}");
    }

    #[test]
    fn pitch_drift_or_a_jerky_level_spoils_a_swell() {
        // Sharpens as it gets louder, then settles back: the classic drift.
        let drifting = sung(8.0, arch, |x| 70.0 * (1.0 - (2.0 * x - 1.0).abs()));
        let r = read_swell(&drifting, NOTE).unwrap();
        assert!(r.pitch < GOOD_PART && !r.clean(), "{r:?}");
        let jerky = sung(8.0, |x| arch(x) + 9.0 * (x * 60.0).sin(), |_| 0.0);
        let r = read_swell(&jerky, NOTE).unwrap();
        assert!(!r.clean(), "{r:?}");
    }
}
