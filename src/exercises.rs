//! The exercise catalogue.

use serde::{Deserialize, Serialize};

/// Every exercise in the menu. The string ids are stored in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExerciseKind {
    /// Paced breathing with a hissed exhale.
    Breathing,
    /// Hold a hummed note; scores stability and live resonance.
    Humming,
    /// Follow a pitch glide (siren) on lip trills.
    LipTrill,
    /// Sustained vowel swelling from soft to loud.
    Crescendo,
    /// Find your lowest and highest comfortable notes.
    PitchRange,
    /// Ear-training game: hear a note, sing it back.
    PitchMatch,
}

impl ExerciseKind {
    /// All exercises in menu order.
    pub const ALL: [ExerciseKind; 6] = [
        ExerciseKind::Breathing,
        ExerciseKind::Humming,
        ExerciseKind::LipTrill,
        ExerciseKind::Crescendo,
        ExerciseKind::PitchMatch,
        ExerciseKind::PitchRange,
    ];

    /// The suggested daily routine, in order: breathe, buzz, glide, then sing.
    pub const DAILY_PLAN: [ExerciseKind; 4] = [
        ExerciseKind::Breathing,
        ExerciseKind::Humming,
        ExerciseKind::LipTrill,
        ExerciseKind::Crescendo,
    ];

    /// Stable id used in the `exercise_results.kind` column.
    pub fn id(self) -> &'static str {
        match self {
            ExerciseKind::Breathing => "breathing",
            ExerciseKind::Humming => "humming",
            ExerciseKind::LipTrill => "lip_trill",
            ExerciseKind::Crescendo => "crescendo",
            ExerciseKind::PitchRange => "pitch_range",
            ExerciseKind::PitchMatch => "pitch_match",
        }
    }

    /// Inverse of [`ExerciseKind::id`].
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }

    /// Full title.
    pub fn title(self) -> &'static str {
        match self {
            ExerciseKind::Breathing => "Diaphragmatic breathing",
            ExerciseKind::Humming => "Humming / buzz (mask resonance)",
            ExerciseKind::LipTrill => "Lip trills with pitch slides",
            ExerciseKind::Crescendo => "Sustained vowel crescendo",
            ExerciseKind::PitchRange => "Pitch range exploration",
            ExerciseKind::PitchMatch => "Pitch match (ear training)",
        }
    }

    /// Short name for cards and chips.
    pub fn short(self) -> &'static str {
        match self {
            ExerciseKind::Breathing => "Breath",
            ExerciseKind::Humming => "Hum",
            ExerciseKind::LipTrill => "Lip trill",
            ExerciseKind::Crescendo => "Crescendo",
            ExerciseKind::PitchRange => "Range",
            ExerciseKind::PitchMatch => "Pitch match",
        }
    }

    /// One-sentence description for the menu.
    pub fn summary(self) -> &'static str {
        match self {
            ExerciseKind::Breathing => {
                "Follow the breathing orb: inhale, hold, then a long steady 'sss'. \
                 Scores how long and how evenly you can hiss."
            }
            ExerciseKind::Humming => {
                "Hold a hummed note and feel the buzz in your lips and nose. Scores pitch \
                 stability and shows a live resonance meter."
            }
            ExerciseKind::LipTrill => {
                "Bubble your lips and ride the glide: follow a moving target up and down. \
                 Scores tracking, coverage and smoothness."
            }
            ExerciseKind::Crescendo => {
                "Hold one vowel on a target note and swell from soft to loud without the \
                 pitch drifting."
            }
            ExerciseKind::PitchRange => {
                "Slide to your lowest and highest comfortable notes and see them light up \
                 on the keyboard."
            }
            ExerciseKind::PitchMatch => {
                "Hear a note, then sing it back. Lock on and hold it to score; faster and \
                 closer is better."
            }
        }
    }

    /// Whether the exercise is fully playable. Every exercise is now.
    pub fn is_ready(self) -> bool {
        true
    }
}

/// Voice types offered in the profile editor, with a comfortable default target note.
pub const VOICE_TYPES: [(&str, i32); 6] = [
    ("Soprano", 67),  // G4
    ("Mezzo", 64),    // E4
    ("Alto", 60),     // C4
    ("Tenor", 55),    // G3
    ("Baritone", 52), // E3
    ("Bass", 48),     // C3
];

/// Default crescendo target note (MIDI) for a voice type; A3 when unknown.
pub fn default_target_midi(voice_type: Option<&str>) -> i32 {
    voice_type
        .and_then(|v| VOICE_TYPES.iter().find(|(n, _)| n.eq_ignore_ascii_case(v)))
        .map_or(57, |(_, m)| *m)
}

/// Choose `n` target notes (MIDI) in `lo..=hi` for the pitch-matching game.
/// Deterministic for a given `seed`; consecutive targets are never the same note
/// and never closer than 2 semitones (when the range allows it), so each round
/// asks for a real leap.
pub fn pick_match_targets(seed: u32, lo: i32, hi: i32, n: usize) -> Vec<i32> {
    let (lo, hi) = (lo.min(hi), lo.max(hi));
    let span = (hi - lo + 1) as u32;
    let mut state = seed ^ 0x9E37_79B9;
    let mut next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state >> 8
    };
    let mut out: Vec<i32> = Vec::with_capacity(n);
    for _ in 0..n {
        let mut pick = lo + (next() % span) as i32;
        for _ in 0..16 {
            if out
                .last()
                .is_none_or(|p| (pick - p).abs() >= 2.min(span as i32 - 1))
            {
                break;
            }
            pick = lo + (next() % span) as i32;
        }
        out.push(pick);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_are_unique() {
        for k in ExerciseKind::ALL {
            assert_eq!(ExerciseKind::from_id(k.id()), Some(k));
        }
        let mut ids: Vec<_> = ExerciseKind::ALL.iter().map(|k| k.id()).collect();
        ids.dedup();
        assert_eq!(ids.len(), ExerciseKind::ALL.len());
        assert!(
            ExerciseKind::DAILY_PLAN
                .iter()
                .all(|k| ExerciseKind::ALL.contains(k))
        );
        assert!(
            ExerciseKind::ALL
                .iter()
                .all(|k| k.is_ready() && !k.short().is_empty())
        );
        assert_eq!(ExerciseKind::from_id("nope"), None);
    }

    #[test]
    fn default_targets() {
        assert_eq!(default_target_midi(Some("tenor")), 55);
        assert_eq!(default_target_midi(None), 57);
        assert_eq!(default_target_midi(Some("unknown")), 57);
    }

    #[test]
    fn match_targets_are_deterministic_in_range_and_varied() {
        for seed in 0..200u32 {
            let t = pick_match_targets(seed, 48, 60, 8);
            assert_eq!(t, pick_match_targets(seed, 48, 60, 8));
            assert_eq!(t.len(), 8);
            assert!(t.iter().all(|m| (48..=60).contains(m)));
            assert!(
                t.windows(2).all(|w| (w[0] - w[1]).abs() >= 2),
                "seed {seed}: {t:?}"
            );
        }
        // Degenerate inputs don't panic or loop forever.
        assert_eq!(pick_match_targets(1, 50, 50, 3), [50, 50, 50]);
        assert_eq!(pick_match_targets(1, 60, 48, 2).len(), 2);
        assert!(pick_match_targets(1, 48, 60, 0).is_empty());
        assert_ne!(
            pick_match_targets(1, 48, 60, 6),
            pick_match_targets(2, 48, 60, 6)
        );
    }
}
