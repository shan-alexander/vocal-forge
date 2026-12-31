//! Range training: the table of low and high exercises and the rules for moving
//! through one session. What each pattern is based on is in
//! `docs/RANGE_TRAINING.md`.
//!
//! An exercise is data: a [`Contour`] (the same glide target the lip-trill
//! exercise uses) whose flat parts are the notes to hold. A [`Session`] moves
//! the pattern one semitone at a time and never needs to know which exercise it
//! is running.

use serde::{Deserialize, Serialize};

use crate::analysis::Frame;
use crate::holds::{SwellReading, hold_is_clean, read_hold, read_swell};
use crate::notes::midi_to_hz;
use crate::quality::{NoteReading, read_note};
use crate::scoring::{Contour, TrillResult, analyze_glide};

/// Lowest note any exercise asks for (G1); the detector is tested down to here.
pub const LOWEST_NOTE: i32 = 31;
/// Highest note any exercise asks for (F6); the detector is tested up to here.
pub const HIGHEST_NOTE: i32 = 89;
/// Rounds in a session, counting the easy one that ends it.
pub const ROUNDS: u32 = 8;
/// How far past the singer's known edge clean rounds may go, in semitones.
pub const BEYOND_EDGE: i32 = 2;
/// How far inside the last clean note the next session starts, in semitones.
pub const WARM_UP: i32 = 2;
/// Rounds in a soft-hold or swell session.
pub const CONTROL_ROUNDS: u32 = 3;
/// Hold asked of the end note before it can count as good quality, in seconds.
pub const HOLD_SECS: f32 = 1.5;
/// Singers follow a target a little late; each note is listened for this long after it.
pub const LAG_SECS: f32 = 0.4;

/// Which end of the range an exercise works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Towards the lowest notes.
    Down,
    /// Towards the highest notes.
    Up,
    /// A slide across the whole range; both ends move.
    Both,
    /// Soft, long notes around a comfortable pitch. Trains control; the range
    /// is not changed.
    Hold,
    /// Swell and fade on one comfortable note (messa di voce).
    Swell,
}

impl Direction {
    /// Whether the low end moves.
    pub fn works_low(self) -> bool {
        matches!(self, Direction::Down | Direction::Both)
    }

    /// Whether the high end moves.
    pub fn works_high(self) -> bool {
        matches!(self, Direction::Up | Direction::Both)
    }

    /// Whether this is a control exercise on a fixed, comfortable note.
    pub fn is_control(self) -> bool {
        matches!(self, Direction::Hold | Direction::Swell)
    }
}

/// What to sing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// Closed-mouth hum.
    Hum,
    /// Bubbled lips.
    LipTrill,
    /// Voice through a drinking straw.
    Straw,
    /// "ee" as in "see".
    Ee,
    /// "oo" as in "soon".
    Oo,
    /// "foo".
    Foo,
    /// "ah".
    Ah,
}

impl Sound {
    /// How it is written on screen.
    pub fn label(self) -> &'static str {
        match self {
            Sound::Hum => "hum",
            Sound::LipTrill => "lip trill",
            Sound::Straw => "through a straw",
            Sound::Ee => "\"ee\"",
            Sound::Oo => "\"oo\"",
            Sound::Foo => "\"foo\"",
            Sound::Ah => "\"ah\"",
        }
    }

    /// Whether clarity and level say anything about this sound. Bubbled and
    /// straw notes are noisy and quiet by design, so they count as touched
    /// but never towards the good-quality range.
    pub fn judges_tone(self) -> bool {
        !matches!(self, Sound::LipTrill | Sound::Straw)
    }
}

/// One entry in the range-training table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeExercise {
    /// Stable id stored in the database.
    pub id: &'static str,
    /// Which end it trains.
    pub direction: Direction,
    /// What to sing.
    pub sound: Sound,
    /// The pattern. For [`Direction::Down`] and [`Direction::Up`] the values
    /// are semitones above the pattern's lowest note; for [`Direction::Both`]
    /// they run from 0 (bottom) to 1 (top) of the span being slid.
    pub contour: Contour,
    /// What to do.
    pub hint: &'static str,
    /// One short piece of practice advice.
    pub tip: &'static str,
}

const FIVE_DOWN: &[(f32, f32)] = &[
    (0.0, 7.0),
    (0.14, 7.0),
    (0.16, 5.0),
    (0.30, 5.0),
    (0.32, 4.0),
    (0.46, 4.0),
    (0.48, 2.0),
    (0.62, 2.0),
    (0.66, 0.0),
    (1.0, 0.0),
];
const TRIAD_DOWN: &[(f32, f32)] = &[
    (0.0, 7.0),
    (0.22, 7.0),
    (0.26, 4.0),
    (0.50, 4.0),
    (0.54, 0.0),
    (1.0, 0.0),
];
const SIGH_DOWN: &[(f32, f32)] = &[(0.0, 7.0), (0.15, 7.0), (0.6, 0.0), (1.0, 0.0)];
const OCTAVE_UP: &[(f32, f32)] = &[
    (0.0, 0.0),
    (0.15, 0.0),
    (0.40, 12.0),
    (0.65, 12.0),
    (0.90, 0.0),
    (1.0, 0.0),
];
const FIFTH_UP: &[(f32, f32)] = &[
    (0.0, 0.0),
    (0.12, 0.0),
    (0.40, 7.0),
    (0.70, 7.0),
    (1.0, 0.0),
];
const FIVE_UP: &[(f32, f32)] = &[
    (0.0, 0.0),
    (0.09, 0.0),
    (0.11, 2.0),
    (0.19, 2.0),
    (0.21, 4.0),
    (0.29, 4.0),
    (0.31, 5.0),
    (0.39, 5.0),
    (0.41, 7.0),
    (0.66, 7.0),
    (0.68, 5.0),
    (0.74, 5.0),
    (0.76, 4.0),
    (0.82, 4.0),
    (0.84, 2.0),
    (0.90, 2.0),
    (0.92, 0.0),
    (1.0, 0.0),
];
const ONE_NOTE: &[(f32, f32)] = &[(0.0, 0.0), (1.0, 0.0)];
const BOTTOM_TO_TOP: &[(f32, f32)] = &[(0.0, 0.0), (0.22, 0.0), (0.75, 1.0), (1.0, 1.0)];
const TOP_TO_BOTTOM: &[(f32, f32)] = &[(0.0, 1.0), (0.22, 1.0), (0.75, 0.0), (1.0, 0.0)];

/// Every exercise, in menu order: low, high, whole range, then control.
pub const EXERCISES: [RangeExercise; 11] = [
    RangeExercise {
        id: "range_five_down_ee",
        direction: Direction::Down,
        sound: Sound::Ee,
        contour: Contour {
            name: "Five down on ee",
            points: FIVE_DOWN,
            secs: 8.0,
        },
        hint: "Step down five notes (5-4-3-2-1) and rest on the last one.",
        tip: "Sing softly. Let the low note come to you; don't press it.",
    },
    RangeExercise {
        id: "range_five_down_oo",
        direction: Direction::Down,
        sound: Sound::Oo,
        contour: Contour {
            name: "Five down on oo",
            points: FIVE_DOWN,
            secs: 8.0,
        },
        hint: "The same five notes down on a rounded \"oo\".",
        tip: "Keep the air moving as you go down, at an easy volume.",
    },
    RangeExercise {
        id: "range_triad_down_foo",
        direction: Direction::Down,
        sound: Sound::Foo,
        contour: Contour {
            name: "5-3-1 down on foo",
            points: TRIAD_DOWN,
            secs: 6.0,
        },
        hint: "Three notes down (5-3-1), starting each with a light \"f\".",
        tip: "A little breath is better than a squeeze.",
    },
    RangeExercise {
        id: "range_sigh_down_hum",
        direction: Direction::Down,
        sound: Sound::Hum,
        contour: Contour {
            name: "Humming slide down",
            points: SIGH_DOWN,
            secs: 7.0,
        },
        hint: "Slide down a fifth like a quiet sigh and settle at the bottom.",
        tip: "Stay relaxed. A creak means you have gone past the clear note.",
    },
    RangeExercise {
        id: "range_octave_slide_oo",
        direction: Direction::Up,
        sound: Sound::Oo,
        contour: Contour {
            name: "Octave slide on oo",
            points: OCTAVE_UP,
            secs: 9.0,
        },
        hint: "Slide lightly up an octave, stay, and slide back.",
        tip: "Soft to medium. Let the voice get lighter as it rises.",
    },
    RangeExercise {
        id: "range_fifth_slide_lip",
        direction: Direction::Up,
        sound: Sound::LipTrill,
        contour: Contour {
            name: "Lip-trill slide up",
            points: FIFTH_UP,
            secs: 7.0,
        },
        hint: "Bubble your lips up a fifth, hold, and come back.",
        tip: "If the bubble stops, ease off instead of blowing harder.",
    },
    RangeExercise {
        id: "range_five_up_ee",
        direction: Direction::Up,
        sound: Sound::Ee,
        contour: Contour {
            name: "Five up and down on ee",
            points: FIVE_UP,
            secs: 10.0,
        },
        hint: "Five notes up and back down (1-2-3-4-5-4-3-2-1), resting at the top.",
        tip: "Go on only after a clean round. Never push louder to get there.",
    },
    RangeExercise {
        id: "range_slide_up_straw",
        direction: Direction::Both,
        sound: Sound::Straw,
        contour: Contour {
            name: "Straw slide, low to high",
            points: BOTTOM_TO_TOP,
            secs: 10.0,
        },
        hint: "Through a straw, start low, slide slowly to the top and stay.",
        tip: "Gentle air. The straw does some of the work for you.",
    },
    RangeExercise {
        id: "range_slide_down_hum",
        direction: Direction::Both,
        sound: Sound::Hum,
        contour: Contour {
            name: "Humming slide, high to low",
            points: TOP_TO_BOTTOM,
            secs: 10.0,
        },
        hint: "Hum a light high note, then slide slowly down to a low one.",
        tip: "Easy at both ends. Rest when you feel tired.",
    },
    RangeExercise {
        id: "range_soft_hold_ee",
        direction: Direction::Hold,
        sound: Sound::Ee,
        contour: Contour {
            name: "Long soft ee",
            points: ONE_NOTE,
            secs: 20.0,
        },
        hint: "Hold one comfortable note as long as is easy, as softly as stays steady.",
        tip: "Stop before you run short of breath. Softer is fine; strain is not.",
    },
    RangeExercise {
        id: "range_swell_fade",
        direction: Direction::Swell,
        sound: Sound::Ah,
        contour: Contour {
            name: "Swell and fade",
            points: ONE_NOTE,
            secs: 12.0,
        },
        hint: "On one breath, start soft, grow to moderately loud, and fade back.",
        tip: "A small, smooth swell is enough. Never shout the middle.",
    },
];

/// Look an exercise up by its stored id.
pub fn exercise(id: &str) -> Option<&'static RangeExercise> {
    EXERCISES.iter().find(|e| e.id == id)
}

/// A singer's notes at the two ends, as MIDI numbers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ends {
    /// Lowest note.
    pub low: Option<i32>,
    /// Highest note.
    pub high: Option<i32>,
}

impl Ends {
    /// Widen to take in `other`.
    pub fn widen(&mut self, other: Ends) {
        self.low = [self.low, other.low].into_iter().flatten().min();
        self.high = [self.high, other.high].into_iter().flatten().max();
    }
}

/// What is known about a singer before a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct History {
    /// The measured comfortable range.
    pub measured: Ends,
    /// Every note ever held with good quality, lowest and highest.
    pub good: Ends,
    /// The furthest notes of the last clean rounds of this exercise (or, if it
    /// is new to them, of any exercise at that end).
    pub last_clean: Ends,
}

impl History {
    /// A note well inside what this singer can already do: the middle of the
    /// good-quality range if it spans a third or more, else of the measured
    /// range. `None` if neither is known.
    pub fn comfortable(&self) -> Option<i32> {
        let mid = |e: Ends, span: i32| {
            let (low, high) = e.low.zip(e.high)?;
            (high - low >= span).then_some((low + high) / 2)
        };
        mid(self.good, 4)
            .or_else(|| mid(self.measured, 0))
            .or_else(|| mid(self.good, 0))
    }
}

/// Where a session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Moving out a semitone after each clean round.
    Climb,
    /// Same note once more after a poor round.
    Retry,
    /// One semitone back in after two poor rounds.
    StepBack,
    /// The easy note that ends the session.
    Easy,
    /// Finished.
    Done,
}

/// The progress of one session through one exercise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Session {
    /// The exercise being run.
    pub exercise: &'static RangeExercise,
    /// Where the session stands.
    pub stage: Stage,
    /// Rounds finished.
    pub round: u32,
    /// Semitones moved out from the start.
    out: i32,
    start_low: i32,
    start_high: i32,
    /// Furthest each end may be asked for.
    cap_low: i32,
    cap_high: i32,
}

impl Session {
    /// Plan a session. `chosen` is a start note the singer picked, used only
    /// when nothing else is known about the end being trained; without either,
    /// there is no session.
    pub fn new(
        exercise: &'static RangeExercise,
        history: History,
        chosen: Option<i32>,
    ) -> Option<Session> {
        let History {
            measured,
            last_clean,
            ..
        } = history;
        let both = exercise.direction == Direction::Both;
        // Start well inside: just past the last clean note, else 5 semitones
        // (3 for a whole-range slide) in from the measured edge.
        let inside = if both { 3 } else { 5 };
        let middle = measured.low.zip(measured.high).map(|(l, h)| (l + h) / 2);
        let low = last_clean
            .low
            .map(|n| n + WARM_UP)
            .or_else(|| {
                measured
                    .low
                    .map(|n| (n + inside).min(middle.unwrap_or(n + inside)))
            })
            .or_else(|| chosen.map(|n| if both { n - 6 } else { n }));
        let high = last_clean
            .high
            .map(|n| n - WARM_UP)
            .or_else(|| {
                measured
                    .high
                    .map(|n| (n - inside).max(middle.unwrap_or(n - inside)))
            })
            .or_else(|| chosen.map(|n| if both { n + 6 } else { n }));
        // Control exercises stay on one comfortable note.
        let comfortable = history.comfortable().or(chosen);
        let (low, high) = match exercise.direction {
            Direction::Hold | Direction::Swell => (comfortable?, comfortable?),
            Direction::Down => (low?, low?),
            Direction::Up => (high?, high?),
            Direction::Both => (low?, high?.max(low? + 5)),
        };
        let edge_low = [measured.low, last_clean.low].into_iter().flatten().min();
        let edge_high = [measured.high, last_clean.high].into_iter().flatten().max();
        let still = exercise.direction.is_control();
        let cap_low = edge_low.map_or(low - 7, |n| n - BEYOND_EDGE);
        let cap_high = edge_high.map_or(high + 7, |n| n + BEYOND_EDGE);
        let (cap_low, cap_high) = if still {
            (low, high)
        } else {
            (cap_low, cap_high)
        };
        let low = low.clamp(LOWEST_NOTE, HIGHEST_NOTE);
        let high = high.clamp(LOWEST_NOTE, HIGHEST_NOTE);
        Some(Session {
            exercise,
            stage: Stage::Climb,
            round: 0,
            out: 0,
            start_low: low,
            start_high: high,
            cap_low: cap_low.clamp(LOWEST_NOTE, low),
            cap_high: cap_high.clamp(high, HIGHEST_NOTE),
        })
    }

    /// The end notes asked for in this round. For a one-ended exercise both
    /// fields hold that one note.
    pub fn edges(&self) -> (i32, i32) {
        let low = (self.start_low - self.out).max(self.cap_low);
        let high = (self.start_high + self.out).min(self.cap_high);
        match self.exercise.direction {
            Direction::Down | Direction::Hold | Direction::Swell => (low, low),
            Direction::Up => (high, high),
            Direction::Both => (low, high),
        }
    }

    /// The note a pattern value of 0 stands for, and semitones per pattern unit.
    pub fn placement(&self) -> (i32, f32) {
        let (low, high) = self.edges();
        match self.exercise.direction {
            Direction::Down | Direction::Hold | Direction::Swell => (low, 1.0),
            Direction::Up => (high - self.exercise.contour.range().1 as i32, 1.0),
            Direction::Both => (low, (high - low) as f32),
        }
    }

    /// The target, as a fractional MIDI note, `frac` (0..=1) through the round.
    pub fn target_at(&self, frac: f32) -> f32 {
        let (root, scale) = self.placement();
        root as f32 + self.exercise.contour.semitones_at(frac) * scale
    }

    /// The reference note to play before the round: where the pattern begins.
    pub fn cue_hz(&self) -> f32 {
        midi_to_hz(self.target_at(0.0))
    }

    /// Whether the session is over.
    pub fn done(&self) -> bool {
        self.stage == Stage::Done
    }

    /// The most rounds this session can run.
    pub fn max_rounds(&self) -> u32 {
        if self.exercise.direction.is_control() {
            CONTROL_ROUNDS
        } else {
            ROUNDS
        }
    }

    fn can_go_further(&self) -> bool {
        let (low, high) = self.edges();
        (self.exercise.direction.works_low() && low > self.cap_low)
            || (self.exercise.direction.works_high() && high < self.cap_high)
    }

    /// Note how the round went and set up the next one. Only a clean round moves
    /// further out; a poor one is repeated once, then the session steps back
    /// and ends on an easy note.
    pub fn advance(&mut self, clean: bool) {
        if self.done() {
            return;
        }
        self.round += 1;
        if self.exercise.direction.is_control() {
            // A fixed note and a fixed number of rounds.
            if self.round >= CONTROL_ROUNDS {
                self.stage = Stage::Done;
            }
            return;
        }
        self.stage = match self.stage {
            Stage::Climb | Stage::Retry if clean => {
                if self.can_go_further() {
                    self.out += 1;
                    Stage::Climb
                } else {
                    Stage::Easy
                }
            }
            Stage::Climb => Stage::Retry,
            Stage::Retry => {
                self.out = (self.out - 1).max(0);
                Stage::StepBack
            }
            Stage::StepBack => Stage::Easy,
            Stage::Easy | Stage::Done => Stage::Done,
        };
        if self.round + 1 >= ROUNDS && self.stage != Stage::Done {
            self.stage = Stage::Easy;
        }
        if self.round >= ROUNDS {
            self.stage = Stage::Done;
        }
        if self.stage == Stage::Easy {
            self.out = 0;
        }
    }
}

/// What one round showed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoundReading {
    /// The low end note asked for and what was heard of it.
    pub low: Option<(i32, NoteReading)>,
    /// The high end note asked for and what was heard of it.
    pub high: Option<(i32, NoteReading)>,
    /// How closely the whole pattern was followed, in the right octave.
    pub glide: Option<TrillResult>,
    /// Whether the round was clean enough to move on.
    pub clean: bool,
    /// The note and reading of a control exercise. These never set `low` or
    /// `high`, so they cannot widen a range.
    pub control: Option<(i32, ControlReading)>,
}

/// What a round of a control exercise showed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ControlReading {
    /// A long soft note.
    Hold(NoteReading),
    /// A swell and fade; `None` if there was too little to judge.
    Swell(Option<SwellReading>),
}

impl RoundReading {
    /// Notes reached.
    pub fn touched(&self) -> Ends {
        self.ends_where(NoteReading::touched)
    }

    /// Notes held with good quality.
    pub fn good(&self, sound: Sound) -> Ends {
        self.ends_where(|n| sound.judges_tone() && n.good())
    }

    fn ends_where(&self, keep: impl Fn(&NoteReading) -> bool) -> Ends {
        let pick = |end: Option<(i32, NoteReading)>| end.filter(|(_, r)| keep(r)).map(|e| e.0);
        Ends {
            low: pick(self.low),
            high: pick(self.high),
        }
    }
}

/// The level of the singer's middle notes: the median of the pitched frames of
/// an early, comfortable round.
pub fn middle_level(frames: &[Frame]) -> Option<f32> {
    let mut levels: Vec<f32> = frames
        .iter()
        .filter(|f| f.hz.is_some())
        .map(|f| f.db)
        .collect();
    levels.sort_by(f32::total_cmp);
    levels.get(levels.len() / 2).copied()
}

/// The stretch of the pattern (as fractions) spent holding `value`.
fn hold_of(contour: &Contour, value: f32) -> Option<(f32, f32)> {
    contour
        .points
        .windows(2)
        .find(|w| w[0].1 == value && w[1].1 == value)
        .map(|w| (w[0].0, w[1].0))
}

/// Read one round. `frames` are timed from the start of the pattern and must
/// not include anything heard while the reference note was sounding.
pub fn read_round(session: &Session, frames: &[Frame], middle_db: Option<f32>) -> RoundReading {
    let exercise = session.exercise;
    if exercise.direction.is_control() {
        return read_control(session, frames);
    }
    let contour = &exercise.contour;
    let (root, scale) = session.placement();
    let (bottom, top) = contour.range();
    let judged = exercise.sound.judges_tone();
    let end = |value: f32, midi: i32| -> Option<(i32, NoteReading)> {
        let (from, to) = hold_of(contour, value)?;
        let (from, to) = (from * contour.secs, to * contour.secs);
        let start = frames.partition_point(|f| f.t < from);
        let stop = frames.partition_point(|f| f.t <= to + LAG_SECS);
        let need = HOLD_SECS.min(0.75 * (to - from));
        let middle = middle_db.filter(|_| judged);
        Some((midi, read_note(&frames[start..stop], midi, need, middle)))
    };
    let (low_note, high_note) = session.edges();
    let low = exercise
        .direction
        .works_low()
        .then(|| end(bottom, low_note))
        .flatten();
    let high = exercise
        .direction
        .works_high()
        .then(|| end(top, high_note))
        .flatten();
    let glide = analyze_glide(
        frames,
        midi_to_hz(root as f32),
        contour,
        contour.secs,
        scale,
        false,
    );
    let passes = |e: &(i32, NoteReading)| {
        if judged {
            e.1.good()
        } else {
            e.1.quality.is_some_and(|q| q.length >= 90.0)
        }
    };
    let clean = (low.is_some() || high.is_some())
        && low.iter().chain(&high).all(passes)
        && glide.as_ref().is_some_and(|g| g.on_contour_ratio >= 0.5);
    RoundReading {
        low,
        high,
        glide,
        clean,
        control: None,
    }
}

fn read_control(session: &Session, frames: &[Frame]) -> RoundReading {
    let (note, _) = session.edges();
    let (reading, clean) = if session.exercise.direction == Direction::Swell {
        let swell = read_swell(frames, note);
        (
            ControlReading::Swell(swell),
            swell.is_some_and(|s| s.clean()),
        )
    } else {
        let hold = read_hold(frames, note);
        (ControlReading::Hold(hold), hold_is_clean(&hold))
    };
    RoundReading {
        low: None,
        high: None,
        glide: None,
        clean,
        control: Some((note, reading)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(low: i32, high: i32) -> History {
        History {
            measured: Ends {
                low: Some(low),
                high: Some(high),
            },
            ..History::default()
        }
    }

    fn get(id: &str) -> &'static RangeExercise {
        exercise(id).expect("in the table")
    }

    /// Sing the pattern exactly, shifted by `octaves`.
    fn sing(session: &Session, octaves: i32) -> Vec<Frame> {
        let secs = session.exercise.contour.secs;
        (0..(secs * 100.0) as usize)
            .map(|i| {
                let t = i as f32 / 100.0;
                let midi = session.target_at(t / secs) + 12.0 * octaves as f32;
                Frame::voiced(t, midi_to_hz(midi), -20.0)
            })
            .collect()
    }

    #[test]
    fn the_table_is_well_formed() {
        for way in [Direction::Down, Direction::Up] {
            assert!(EXERCISES.iter().filter(|e| e.direction == way).count() >= 3);
        }
        for e in &EXERCISES {
            assert!(
                e.id.starts_with("range_") && exercise(e.id) == Some(e),
                "{}",
                e.id
            );
            assert!(!e.hint.is_empty() && !e.tip.is_empty());
            let p = e.contour.points;
            assert!(p.windows(2).all(|w| w[0].0 < w[1].0), "{}", e.id);
            assert_eq!((p[0].0, p[p.len() - 1].0), (0.0, 1.0));
            let (bottom, top) = e.contour.range();
            assert_eq!(bottom, 0.0);
            // The notes being trained are held long enough to be judged.
            let ends = [
                (e.direction.works_low(), bottom),
                (e.direction.works_high(), top),
            ];
            for (on, value) in ends {
                if on {
                    let (from, to) = hold_of(&e.contour, value).expect("a hold");
                    assert!((to - from) * e.contour.secs >= 1.5, "{}", e.id);
                }
            }
        }
    }

    #[test]
    fn every_exercise_reads_a_true_performance_clean_and_an_octave_off_as_nothing() {
        for e in EXERCISES.iter().filter(|e| !e.direction.is_control()) {
            let session = Session::new(e, measured(45, 64), None).expect("session");
            let frames = sing(&session, 0);
            let reading = read_round(&session, &frames, middle_level(&frames));
            assert!(reading.clean, "{}: {reading:?}", e.id);
            let (low, high) = session.edges();
            let touched = reading.touched();
            assert_eq!(
                touched.low,
                e.direction.works_low().then_some(low),
                "{}",
                e.id
            );
            assert_eq!(
                touched.high,
                e.direction.works_high().then_some(high),
                "{}",
                e.id
            );
            assert_eq!(
                reading.good(e.sound) == Ends::default(),
                !e.sound.judges_tone()
            );
            for octaves in [-1, 1] {
                let off = read_round(&session, &sing(&session, octaves), None);
                assert_eq!(off.touched(), Ends::default(), "{} {octaves}", e.id);
                assert!(!off.clean);
            }
        }
    }

    #[test]
    fn starts_inside_and_steps_out_one_semitone_per_clean_round() {
        let mut s = Session::new(get("range_five_down_ee"), measured(40, 64), None).unwrap();
        assert_eq!(s.edges().0, 45);
        let mut asked = Vec::new();
        while !s.done() {
            asked.push(s.edges().0);
            s.advance(true);
        }
        // Seven rounds outwards, then the easy note again.
        assert_eq!(asked, [45, 44, 43, 42, 41, 40, 39, 45]);
        let mut up = Session::new(get("range_five_up_ee"), measured(40, 64), None).unwrap();
        assert_eq!(up.edges().1, 59);
        up.advance(true);
        assert_eq!(up.edges().1, 60);
        assert_eq!(up.cue_hz(), midi_to_hz(53.0));
    }

    #[test]
    fn a_poor_round_repeats_once_then_steps_back_and_ends_easy() {
        let mut s = Session::new(get("range_five_down_oo"), measured(40, 64), None).unwrap();
        s.advance(true); // 44
        s.advance(false);
        assert_eq!((s.stage, s.edges().0), (Stage::Retry, 44));
        s.advance(false);
        assert_eq!((s.stage, s.edges().0), (Stage::StepBack, 45));
        s.advance(true); // even a clean step-back does not push out again
        assert_eq!((s.stage, s.edges().0), (Stage::Easy, 45));
        s.advance(true);
        assert!(s.done());
        // A clean retry carries on.
        let mut s = Session::new(get("range_five_down_oo"), measured(40, 64), None).unwrap();
        s.advance(false);
        s.advance(true);
        assert_eq!((s.stage, s.edges().0), (Stage::Climb, 44));
    }

    #[test]
    fn never_asks_past_the_edge_allowance_or_the_detector() {
        let mut history = measured(32, 88);
        history.last_clean = Ends {
            low: Some(32),
            high: Some(88),
        };
        for e in &EXERCISES {
            let mut s = Session::new(e, history, None).unwrap();
            while !s.done() {
                let (low, high) = s.edges();
                assert!(low >= LOWEST_NOTE && high <= HIGHEST_NOTE, "{}", e.id);
                s.advance(true);
            }
        }
        // With a narrow measured range it stops two semitones past the edge.
        let mut s = Session::new(get("range_sigh_down_hum"), measured(50, 54), None).unwrap();
        let mut lowest = 127;
        while !s.done() {
            lowest = lowest.min(s.edges().0);
            s.advance(true);
        }
        assert_eq!(lowest, 48);
    }

    #[test]
    fn resumes_a_little_inside_the_last_clean_note() {
        let mut history = measured(40, 64);
        history.last_clean = Ends {
            low: Some(38),
            high: Some(67),
        };
        let start = |id| Session::new(get(id), history, None).unwrap().edges();
        assert_eq!(start("range_five_down_ee").0, 40);
        assert_eq!(start("range_octave_slide_oo").1, 65);
        assert_eq!(start("range_slide_up_straw"), (40, 65));
    }

    #[test]
    fn control_exercises_stay_on_one_comfortable_note_and_move_no_range() {
        for id in ["range_soft_hold_ee", "range_swell_fade"] {
            let history = History {
                good: Ends {
                    low: Some(48),
                    high: Some(60),
                },
                ..measured(40, 70)
            };
            let mut s = Session::new(get(id), history, Some(70)).unwrap();
            for _ in 0..CONTROL_ROUNDS {
                assert_eq!(s.edges(), (54, 54), "{id}");
                let reading = read_round(&s, &sing(&s, 0), None);
                assert_eq!(reading.touched(), Ends::default());
                assert_eq!(reading.good(s.exercise.sound), Ends::default());
                s.advance(true);
            }
            assert!(s.done(), "{id}");
        }
        let narrow = History {
            good: Ends {
                low: Some(50),
                high: Some(51),
            },
            ..measured(40, 70)
        };
        assert_eq!(narrow.comfortable(), Some(55));
        assert_eq!(History::default().comfortable(), None);
    }

    #[test]
    fn with_nothing_known_it_needs_a_chosen_note() {
        let e = get("range_five_down_ee");
        assert_eq!(Session::new(e, History::default(), None), None);
        let s = Session::new(e, History::default(), Some(48)).unwrap();
        assert_eq!(s.edges().0, 48);
        let s = Session::new(get("range_slide_down_hum"), History::default(), Some(55)).unwrap();
        assert_eq!(s.edges(), (49, 61));
    }

    #[test]
    fn range_rounds_do_not_credit_skipped_audio() {
        for e in EXERCISES.iter().filter(|e| !e.direction.is_control()) {
            let session = Session::new(e, measured(45, 64), None).unwrap();
            let full = sing(&session, 0);
            // Only the first 0.3 s of each second reached the scorer.
            let kept: Vec<Frame> = full
                .iter()
                .copied()
                .filter(|f| {
                    let m = (f.t * 100.0).round() as usize;
                    m % 100 < 30
                })
                .collect();
            let before = read_round(&session, &full, None);
            let after = read_round(&session, &kept, None);
            assert!(before.clean, "{}: {before:?}", e.id);
            let g = after.glide.as_ref().expect("enough frames");
            assert!((g.voiced_ratio - 0.3).abs() < 0.02, "{}: {after:?}", e.id);
            assert!(!after.clean, "{}: {after:?}", e.id);
            assert_eq!(after.good(e.sound), Ends::default(), "{}: {after:?}", e.id);
        }
    }
}
