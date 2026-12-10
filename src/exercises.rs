//! The exercise catalogue.

use serde::{Deserialize, Serialize};

/// Every exercise in the menu. The string ids are stored in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExerciseKind {
    Breathing,
    Humming,
    LipTrill,
    Crescendo,
    PitchRange,
}

impl ExerciseKind {
    pub const ALL: [ExerciseKind; 5] = [
        ExerciseKind::Breathing,
        ExerciseKind::Humming,
        ExerciseKind::LipTrill,
        ExerciseKind::Crescendo,
        ExerciseKind::PitchRange,
    ];

    /// Stable id used in the `exercise_results.kind` column.
    pub fn id(self) -> &'static str {
        match self {
            ExerciseKind::Breathing => "breathing",
            ExerciseKind::Humming => "humming",
            ExerciseKind::LipTrill => "lip_trill",
            ExerciseKind::Crescendo => "crescendo",
            ExerciseKind::PitchRange => "pitch_range",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            ExerciseKind::Breathing => "Diaphragmatic breathing",
            ExerciseKind::Humming => "Humming / buzz (mask resonance)",
            ExerciseKind::LipTrill => "Lip trills with pitch slides",
            ExerciseKind::Crescendo => "Sustained vowel crescendo",
            ExerciseKind::PitchRange => "Pitch range exploration",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            ExerciseKind::Breathing => {
                "Paced inhale / hold / long hissed exhale to build breath support. \
                 Planned: a breath pacer and an 'sss' duration timer from the mic level."
            }
            ExerciseKind::Humming => {
                "Hum on 'mm' / 'ng' and feel the buzz in the lips and nose. \
                 Planned: a resonance score from the 2–4 kHz band."
            }
            ExerciseKind::LipTrill => {
                "Bubble the lips while sliding up and down (sirens). \
                 Planned: a target glide curve to follow and a slide-smoothness score."
            }
            ExerciseKind::Crescendo => {
                "Hold one vowel on a target note and swell from soft to loud without the \
                 pitch drifting. Scores pitch stability, time on target and the loudness ramp."
            }
            ExerciseKind::PitchRange => {
                "Slide to your lowest and highest comfortable notes. A note counts once you \
                 hold it for about a third of a second."
            }
        }
    }

    /// Whether the exercise is fully playable in this prototype.
    pub fn is_ready(self) -> bool {
        matches!(self, ExerciseKind::Crescendo | ExerciseKind::PitchRange)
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
        assert_eq!(ids.len(), 5);
        assert_eq!(ExerciseKind::from_id("nope"), None);
    }

    #[test]
    fn default_targets() {
        assert_eq!(default_target_midi(Some("tenor")), 55);
        assert_eq!(default_target_midi(None), 57);
        assert_eq!(default_target_midi(Some("unknown")), 57);
    }
}
