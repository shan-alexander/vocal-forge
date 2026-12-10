//! Equal-temperament note naming (A4 = 440 Hz).

/// Note names using sharps.
pub const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// MIDI note number of A4.
pub const A4_MIDI: i32 = 69;
/// Frequency of A4 in Hz.
pub const A4_HZ: f32 = 440.0;

/// Fractional MIDI note number for a frequency (69.0 = A4).
pub fn hz_to_midi(hz: f32) -> f32 {
    A4_MIDI as f32 + 12.0 * (hz / A4_HZ).log2()
}

/// Frequency of a (possibly fractional) MIDI note number.
pub fn midi_to_hz(midi: f32) -> f32 {
    A4_HZ * 2f32.powf((midi - A4_MIDI as f32) / 12.0)
}

/// Scientific-pitch name of a MIDI note, e.g. 60 → `"C4"`, 70 → `"A#4"`.
pub fn midi_name(midi: i32) -> String {
    let pc = midi.rem_euclid(12) as usize;
    let octave = midi.div_euclid(12) - 1;
    format!("{}{}", NOTE_NAMES[pc], octave)
}

/// Signed distance from `a` to `b` in cents (positive if `b` is higher).
pub fn cents_between(a_hz: f32, b_hz: f32) -> f32 {
    1200.0 * (b_hz / a_hz).log2()
}

/// The nearest equal-tempered note to a frequency, with the offset in cents.
#[derive(Debug, Clone, PartialEq)]
pub struct NoteReading {
    /// Nearest MIDI note number.
    pub midi: i32,
    /// Its name, e.g. `"A4"`.
    pub name: String,
    /// Offset from that note in cents, in `-50.0..=50.0`.
    pub cents: f32,
}

impl NoteReading {
    /// Read the nearest note for `hz`. Returns `None` for non-positive or non-finite input.
    pub fn from_hz(hz: f32) -> Option<Self> {
        if !hz.is_finite() || hz <= 0.0 {
            return None;
        }
        let m = hz_to_midi(hz);
        let midi = m.round() as i32;
        Some(Self {
            midi,
            name: midi_name(midi),
            cents: (m - midi as f32) * 100.0,
        })
    }

    /// e.g. `"A4 +12¢"`.
    pub fn label(&self) -> String {
        format!("{} {:+.0}¢", self.name, self.cents)
    }
}

/// Parse a note name such as `"C4"`, `"F#3"`, `"Bb2"` into a MIDI number.
pub fn parse_note(name: &str) -> Option<i32> {
    let s = name.trim();
    let mut chars = s.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest: &str = chars.as_str();
    let (acc, rest) = match rest.chars().next() {
        Some('#') | Some('♯') => (1, &rest[rest.chars().next()?.len_utf8()..]),
        Some('b') | Some('♭') => (-1, &rest[rest.chars().next()?.len_utf8()..]),
        _ => (0, rest),
    };
    let octave: i32 = rest.parse().ok()?;
    Some((octave + 1) * 12 + base + acc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_round_trip() {
        assert!((midi_to_hz(69.0) - 440.0).abs() < 1e-3);
        assert!((midi_to_hz(60.0) - 261.6256).abs() < 1e-2);
        assert!((hz_to_midi(440.0) - 69.0).abs() < 1e-5);
        assert!((hz_to_midi(110.0) - 45.0).abs() < 1e-5);
        for m in 30..100 {
            assert!((hz_to_midi(midi_to_hz(m as f32)) - m as f32).abs() < 1e-3);
        }
    }

    #[test]
    fn names() {
        assert_eq!(midi_name(60), "C4");
        assert_eq!(midi_name(69), "A4");
        assert_eq!(midi_name(70), "A#4");
        assert_eq!(midi_name(40), "E2");
        assert_eq!(midi_name(0), "C-1");
        assert_eq!(midi_name(-1), "B-2");
    }

    #[test]
    fn readings_and_cents() {
        let r = NoteReading::from_hz(440.0).unwrap();
        assert_eq!((r.midi, r.name.as_str()), (69, "A4"));
        assert!(r.cents.abs() < 0.01);

        // +25 cents above A4.
        let r = NoteReading::from_hz(440.0 * 2f32.powf(25.0 / 1200.0)).unwrap();
        assert_eq!(r.name, "A4");
        assert!((r.cents - 25.0).abs() < 0.05);

        // -30 cents below C4 still reads as C4.
        let r = NoteReading::from_hz(midi_to_hz(60.0 - 0.30)).unwrap();
        assert_eq!(r.name, "C4");
        assert!((r.cents + 30.0).abs() < 0.05);

        // +60 cents above E3 rounds up to F3 at -40.
        let r = NoteReading::from_hz(midi_to_hz(52.6)).unwrap();
        assert_eq!(r.name, "F3");
        assert!((r.cents + 40.0).abs() < 0.05);
        assert_eq!(r.label(), "F3 -40¢");

        assert!(NoteReading::from_hz(0.0).is_none());
        assert!(NoteReading::from_hz(f32::NAN).is_none());
    }

    #[test]
    fn cents_between_octave_and_semitone() {
        assert!((cents_between(220.0, 440.0) - 1200.0).abs() < 1e-3);
        assert!((cents_between(440.0, 220.0) + 1200.0).abs() < 1e-3);
        assert!((cents_between(midi_to_hz(60.0), midi_to_hz(61.0)) - 100.0).abs() < 1e-2);
    }

    #[test]
    fn parse_note_names() {
        assert_eq!(parse_note("C4"), Some(60));
        assert_eq!(parse_note("a4"), Some(69));
        assert_eq!(parse_note("F#3"), Some(54));
        assert_eq!(parse_note("Bb2"), Some(46));
        assert_eq!(parse_note("C-1"), Some(0));
        assert_eq!(parse_note("H2"), None);
        assert_eq!(parse_note("C"), None);
    }

    #[test]
    fn name_parse_round_trip_for_every_midi_note() {
        for m in -12..=140 {
            assert_eq!(parse_note(&midi_name(m)), Some(m), "{}", midi_name(m));
        }
    }

    #[test]
    fn reading_recovers_note_and_cents_everywhere() {
        for midi in 0..=127 {
            for tenth in -499..=499 {
                let cents = tenth as f32 / 10.0;
                let hz = midi_to_hz(midi as f32 + cents / 100.0);
                let r = NoteReading::from_hz(hz).unwrap();
                assert_eq!(r.midi, midi, "{hz} Hz = midi {midi} {cents:+}¢");
                assert!(
                    (r.cents - cents).abs() < 0.2,
                    "{hz}: {} vs {cents}",
                    r.cents
                );
                assert!(r.cents.abs() <= 50.0 + 1e-3);
            }
        }
    }

    #[test]
    fn cents_between_is_antisymmetric_and_additive() {
        for (a, b, c) in [(100.0f32, 150.0, 400.0), (82.4, 440.0, 1046.5)] {
            assert!((cents_between(a, b) + cents_between(b, a)).abs() < 1e-3);
            assert!((cents_between(a, b) + cents_between(b, c) - cents_between(a, c)).abs() < 0.01);
        }
    }

    #[test]
    fn extreme_frequencies_do_not_panic() {
        for hz in [f32::MIN_POSITIVE, 1e-30, 1e-6, 1e9, f32::MAX] {
            let r = NoteReading::from_hz(hz).unwrap();
            assert!(r.cents.is_finite());
            let _ = r.label();
        }
        for hz in [f32::INFINITY, f32::NEG_INFINITY, -1.0, -0.0, 0.0, f32::NAN] {
            assert!(NoteReading::from_hz(hz).is_none(), "{hz}");
        }
    }

    #[test]
    fn parse_note_never_panics_on_odd_input() {
        for s in [
            "",
            " ",
            "#",
            "b",
            "C#",
            "Cb",
            "C##4",
            "C4x",
            "é4",
            "♯♭",
            "A\u{301}4",
            "A-",
            "A99999999999",
            "C-99999999999",
            "\u{1F3A4}",
            "Ab4",
            "C♯4",
            "D♭3",
        ] {
            let _ = parse_note(s);
        }
        assert_eq!(parse_note("C♯4"), Some(61));
        assert_eq!(parse_note("D♭3"), Some(49));
        assert_eq!(parse_note("  A4  "), Some(69));
    }
}
