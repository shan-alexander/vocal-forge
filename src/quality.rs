//! How good a held note was, from signals the tracker already measures.
//!
//! This is an **uncalibrated guide**, not a judgement of technique and not a
//! health measure. It can tell a steady, clear, strong-enough tone from a
//! wobbly, noisy or faint one. It cannot tell which register or laryngeal
//! mechanism made the sound, whether the throat was tense, whether the singer
//! pushed to get there, whether the vowel was right, or whether anything
//! hurts. A noisy room lowers the clarity figure, and wide vibrato lowers the
//! steadiness figure.

use serde::{Deserialize, Serialize};

use crate::analysis::Frame;
use crate::notes::{cents_between, midi_to_hz};

/// How close to the note counts as singing it, in cents. The octave matters.
pub const IN_TUNE_CENTS: f32 = 50.0;
/// A note held this long counts as touched.
pub const TOUCH_SECS: f32 = 0.25;
/// Each part must reach this for a note to count as good quality.
pub const GOOD_PART: f32 = 50.0;
/// Pauses in detection up to this long do not break a held note.
const BRIDGE_SECS: f32 = 0.06;

/// The separate parts of a held note's quality, each 0–100.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NoteQuality {
    /// Pitch wobble: full marks at 15 cents of spread or less, none at 45.
    pub steadiness: f32,
    /// Harmonic-to-noise ratio, lowered by frames with no pitch at all.
    pub clarity: f32,
    /// Level against the singer's own middle notes: full marks within 9 dB,
    /// none 21 dB down. Louder than that earns nothing. `None` until there is
    /// a middle note to compare with.
    pub loudness: Option<f32>,
    /// Share of the asked-for length that was held.
    pub length: f32,
}

impl NoteQuality {
    /// The average of the parts that could be measured.
    pub fn overall(&self) -> f32 {
        let loud = self.loudness.unwrap_or(0.0);
        let n = if self.loudness.is_some() { 4.0 } else { 3.0 };
        (self.steadiness + self.clarity + self.length + loud) / n
    }

    /// Whether every measured part passes and nearly the whole length was held.
    pub fn is_good(&self) -> bool {
        self.steadiness >= GOOD_PART
            && self.clarity >= GOOD_PART
            && self.loudness.is_none_or(|l| l >= GOOD_PART)
            && self.length >= 90.0
    }
}

/// What the microphone heard of one asked-for note.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct NoteReading {
    /// Longest stretch in tune, in seconds.
    pub held_secs: f32,
    /// Median level of that stretch in dBFS.
    pub level_db: f32,
    /// Quality of that stretch, if the note was touched at all.
    pub quality: Option<NoteQuality>,
}

impl NoteReading {
    /// The note was reached and held for at least [`TOUCH_SECS`].
    pub fn touched(&self) -> bool {
        self.quality.is_some()
    }

    /// The note was held long enough and every part passed.
    pub fn good(&self) -> bool {
        self.quality.is_some_and(|q| q.is_good())
    }
}

/// Read the note `midi` out of `frames`. `need_secs` is the length asked for
/// and `middle_db` the level of the singer's own middle notes, if known.
///
/// Only the exact octave counts.
///
/// ```
/// use vocal_forge::analysis::Frame;
/// use vocal_forge::quality::read_note;
/// let frames: Vec<Frame> = (0..200)
///     .map(|i| Frame::voiced(i as f32 * 0.01, 110.0, -20.0))
///     .collect();
/// assert!(read_note(&frames, 45, 1.5, Some(-18.0)).good()); // A2
/// assert!(!read_note(&frames, 57, 1.5, None).touched()); // A3, an octave up
/// ```
pub fn read_note(
    frames: &[Frame],
    midi: i32,
    need_secs: f32,
    middle_db: Option<f32>,
) -> NoteReading {
    let target = midi_to_hz(midi as f32);
    let in_tune = |f: &Frame| {
        f.hz.is_some_and(|hz| cents_between(target, hz).abs() <= IN_TUNE_CENTS)
    };
    // Longest run of in-tune frames; a short gap with no pitch does not end it,
    // a different pitch does.
    if frames.len() < 2 {
        return NoteReading::default();
    }
    let hop = crate::analysis::frame_hop(frames);
    let (mut best, mut best_secs) = (0..0, 0.0f32);
    let mut run: Option<(usize, usize)> = None;
    for (i, f) in frames.iter().enumerate() {
        if in_tune(f) {
            let first = match run {
                Some((first, last)) if f.t - frames[last].t <= BRIDGE_SECS + hop => first,
                _ => i,
            };
            run = Some((first, i));
            let secs = f.t - frames[first].t + hop;
            if secs > best_secs {
                (best, best_secs) = (first..i + 1, secs);
            }
        } else if f.hz.is_some() {
            run = None;
        }
    }
    let held = &frames[best];
    if held.is_empty() {
        return NoteReading::default();
    }
    let mut levels: Vec<f32> = held.iter().map(|f| f.db).collect();
    levels.sort_by(f32::total_cmp);
    let level_db = levels[levels.len() / 2];

    // Leave the slide into the note out of the wobble and clarity figures.
    let body = &held[held.len() / 10..];
    let (mut n, mut sum, mut sq, mut hnr) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for f in body {
        if let Some(hz) = f.hz {
            let c = cents_between(target, hz);
            n += 1.0;
            sum += c;
            sq += c * c;
            hnr += f
                .hnr_db
                .unwrap_or_else(|| crate::spectrum::hnr_from_clarity(f.clarity));
        }
    }
    let n = n.max(1.0);
    let spread = (sq / n - (sum / n).powi(2)).max(0.0).sqrt();
    let part = |x: f32| (100.0 * x).clamp(0.0, 100.0);
    let quality = (best_secs >= TOUCH_SECS).then(|| NoteQuality {
        steadiness: part((45.0 - spread) / 30.0),
        clarity: part((hnr / n - 6.0) / 14.0) * (n / body.len() as f32),
        loudness: middle_db.map(|m| part((level_db - m + 21.0) / 12.0)),
        length: part(best_secs / need_secs.max(TOUCH_SECS)),
    });
    NoteReading {
        held_secs: best_secs,
        level_db,
        quality,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Tracker;
    use std::f32::consts::TAU;

    const SR: u32 = 48_000;

    /// Two seconds of audio through the range-mode tracker.
    fn listen(mut sample: impl FnMut(usize, f32) -> f32) -> Vec<Frame> {
        let x: Vec<f32> = (0..2 * SR as usize)
            .map(|i| sample(i, i as f32 / SR as f32))
            .collect();
        let mut t = Tracker::new(SR);
        t.set_range_mode(true);
        // In chunks, as a sound card delivers it.
        x.chunks(480).flat_map(|c| t.push(c)).collect()
    }

    fn noise() -> impl FnMut() -> f32 {
        let mut seed = 7u32;
        move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 32_768.0 - 1.0
        }
    }

    fn voice(hz: f32, t: f32) -> f32 {
        (1..=5)
            .map(|k| (TAU * hz * k as f32 * t).sin() * 0.2 / k as f32)
            .sum()
    }

    /// Irregular decaying pulses, a stand-in for vocal fry.
    fn fry(hz: f32, jitter: f32) -> Vec<Frame> {
        let mut white = noise();
        let (mut since, mut period, mut amp) = (0usize, 0usize, 0.0f32);
        listen(move |_, _| {
            if since >= period {
                since = 0;
                period = (SR as f32 / hz * (1.0 + jitter * white())) as usize;
                amp = 0.6 * (1.0 + 0.5 * white());
            }
            since += 1;
            let t = since as f32 / SR as f32;
            amp * (-t * 600.0).exp() * (TAU * 500.0 * t).sin()
        })
    }

    fn score(r: NoteReading) -> f32 {
        r.quality.map_or(0.0, |q| q.overall())
    }

    #[test]
    fn a_clear_low_note_beats_breathy_and_creaky_ones() {
        let note = 40; // E2
        let hz = midi_to_hz(note as f32);
        let clean = read_note(&listen(|_, t| voice(hz, t)), note, 1.5, None);
        assert!(clean.good(), "{clean:?}");
        let mut white = noise();
        let breathy = listen(|_, t| voice(hz, t) + 0.12 * white());
        let breathy = read_note(&breathy, note, 1.5, None);
        assert!(!breathy.good(), "{breathy:?}");
        let creaky = read_note(&fry(hz, 0.12), note, 1.5, None);
        assert!(!creaky.good(), "{creaky:?}");
        assert!(score(clean) > score(breathy) + 10.0, "{breathy:?}");
        assert!(score(clean) > score(creaky) + 10.0, "{creaky:?}");
    }

    #[test]
    fn the_octave_matters() {
        let frames = listen(|_, t| voice(130.81, t)); // C3
        assert!(read_note(&frames, 48, 1.5, None).good());
        for wrong in [36, 60] {
            assert!(!read_note(&frames, wrong, 1.5, None).touched(), "{wrong}");
        }
        // A weak fundamental must not turn a C2 into a C3.
        let weak = listen(|_, t| {
            let hz = 65.41;
            0.02 * (TAU * hz * t).sin()
                + 0.2 * (TAU * 2.0 * hz * t).sin()
                + 0.05 * (TAU * 3.0 * hz * t).sin()
        });
        assert!(read_note(&weak, 36, 1.5, None).touched());
        assert!(!read_note(&weak, 48, 1.5, None).touched());
    }

    #[test]
    fn faint_short_and_wobbly_notes_are_touched_but_not_good() {
        let steady = |db: f32, secs: f32| -> Vec<Frame> {
            (0..(secs * 100.0) as usize)
                .map(|i| Frame::voiced(i as f32 * 0.01, 110.0, db))
                .collect()
        };
        let faint = read_note(&steady(-45.0, 2.0), 45, 1.5, Some(-20.0));
        assert!(faint.touched() && !faint.good());
        assert_eq!(faint.quality.and_then(|q| q.loudness), Some(0.0));
        let loud = read_note(&steady(-6.0, 2.0), 45, 1.5, Some(-20.0));
        assert_eq!(loud.quality.and_then(|q| q.loudness), Some(100.0));
        let short = read_note(&steady(-20.0, 0.6), 45, 1.5, Some(-20.0));
        assert!(short.touched() && !short.good());
        assert!(!read_note(&steady(-20.0, 0.1), 45, 1.5, None).touched());
        let wobbly: Vec<Frame> = (0..200)
            .map(|i| {
                let cents = if i / 8 % 2 == 0 { 45.0 } else { -45.0 };
                let hz = 110.0 * 2f32.powf(cents / 1200.0);
                Frame::voiced(i as f32 * 0.01, hz, -20.0)
            })
            .collect();
        let wobbly = read_note(&wobbly, 45, 1.5, None);
        assert!(wobbly.touched() && !wobbly.good(), "{wobbly:?}");
    }

    #[test]
    fn short_dropouts_are_bridged_and_empty_input_is_nothing() {
        let frames: Vec<Frame> = (0..200)
            .map(|i| {
                if i % 50 < 3 {
                    Frame::unvoiced(i as f32 * 0.01, -20.0)
                } else {
                    Frame::voiced(i as f32 * 0.01, 110.0, -20.0)
                }
            })
            .collect();
        assert!(read_note(&frames, 45, 1.5, None).held_secs > 1.8);
        assert_eq!(read_note(&[], 45, 1.5, None), NoteReading::default());
    }

    #[test]
    fn skipped_audio_does_not_join_or_lengthen_held_notes() {
        let block = |from: usize, to: usize| {
            (from..to).map(|i| Frame::voiced(i as f32 * 0.01, 110.0, -20.0))
        };
        // Two brief fragments more than a second apart are not a held note.
        let fragments: Vec<Frame> = block(0, 2).chain(block(120, 122)).collect();
        let r = read_note(&fragments, 45, 1.5, None);
        assert!(!r.touched(), "{r:?}");
        assert!((r.held_secs - 0.02).abs() < 1e-4, "{r:?}");

        // Half a second, a long gap, then 0.8 s: neither side is a full hold.
        let split: Vec<Frame> = block(0, 50)
            .chain(block(170, 250))
            .chain((250..260).map(|i| Frame::unvoiced(i as f32 * 0.01, -90.0)))
            .collect();
        let r = read_note(&split, 45, 1.5, None);
        assert!((r.held_secs - 0.8).abs() < 1e-3, "{r:?}");
        assert!(!r.good(), "{r:?}");

        // A full hold after a gap is still measured correctly, and short
        // detection dropouts inside it are still bridged.
        let mut full: Vec<Frame> = block(0, 20).chain(block(170, 340)).collect();
        for f in &mut full[80..83] {
            f.hz = None;
        }
        let r = read_note(&full, 45, 1.5, None);
        assert!((r.held_secs - 1.7).abs() < 1e-3, "{r:?}");
        assert!(r.good(), "{r:?}");
    }
}
