//! Fundamental-frequency estimation with the YIN algorithm.
//!
//! This is a small, allocation-light, pure-Rust implementation of
//! de Cheveigné & Kawahara, "YIN, a fundamental frequency estimator for
//! speech and music" (JASA 2002): the squared-difference function, the
//! cumulative-mean-normalised difference (CMND), an absolute threshold,
//! and parabolic interpolation around the chosen lag.

/// A single pitch estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PitchEstimate {
    /// Fundamental frequency in Hz.
    pub hz: f32,
    /// `1 - CMND(tau)` at the chosen lag: ~1.0 for a clean periodic signal,
    /// lower for breathy or noisy input.
    pub clarity: f32,
}

/// YIN pitch detector configured for a sample rate and a frequency range.
#[derive(Debug, Clone)]
pub struct Yin {
    sample_rate: f32,
    threshold: f32,
    tau_min: usize,
    tau_max: usize,
    /// Integration window (number of samples compared per lag).
    window: usize,
    /// Signals quieter than this RMS are treated as silence.
    silence_rms: f32,
    diff: Vec<f32>,
}

impl Yin {
    /// Lowest frequency the default voice detector looks for (below a bass's E2).
    pub const DEFAULT_MIN_HZ: f32 = 60.0;
    /// Highest frequency the default voice detector looks for (around C6).
    pub const DEFAULT_MAX_HZ: f32 = 1100.0;

    /// A detector tuned for the singing voice at `sample_rate`.
    pub fn for_voice(sample_rate: u32) -> Self {
        Self::new(
            sample_rate,
            Self::DEFAULT_MIN_HZ,
            Self::DEFAULT_MAX_HZ,
            0.15,
        )
    }

    /// Create a detector for `min_hz..=max_hz` with YIN's absolute `threshold`
    /// (0.10–0.20 is typical; lower is stricter).
    pub fn new(sample_rate: u32, min_hz: f32, max_hz: f32, threshold: f32) -> Self {
        assert!(sample_rate >= 4000, "sample rate must be at least 4 kHz");
        assert!(
            min_hz > 0.0 && max_hz > min_hz,
            "need 0 < min_hz < max_hz (got {min_hz}..{max_hz})"
        );
        let sr = sample_rate as f32;
        let tau_min = ((sr / max_hz).floor() as usize).max(2);
        let tau_max = (sr / min_hz).ceil() as usize + 1;
        // Integrate over at least two periods of the lowest pitch.
        let window = tau_max.max(256);
        Self {
            sample_rate: sr,
            threshold,
            tau_min,
            tau_max,
            window,
            silence_rms: 1e-3,
            diff: vec![0.0; tau_max + 2],
        }
    }

    /// Number of samples [`Yin::detect`] needs to see.
    pub fn frame_len(&self) -> usize {
        self.window + self.tau_max + 2
    }

    /// Sample rate the detector was built for.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate as u32
    }

    /// Change the (DC-removed) RMS below which a frame counts as silence.
    pub fn set_silence_rms(&mut self, rms: f32) {
        self.silence_rms = if rms.is_finite() { rms.max(0.0) } else { 1e-3 };
    }

    /// Set the silence gate in dBFS (see [`Yin::set_silence_rms`]).
    pub fn set_silence_db(&mut self, db: f32) {
        self.set_silence_rms(10f32.powf(db / 20.0));
    }

    /// Estimate the pitch of the **last** [`Yin::frame_len`] samples of `samples`.
    ///
    /// Returns `None` for silence, unvoiced/noisy frames, or too-short input.
    pub fn detect(&mut self, samples: &[f32]) -> Option<PitchEstimate> {
        let need = self.frame_len();
        if samples.len() < need {
            return None;
        }
        let x = &samples[samples.len() - need..];
        if ac_rms(&x[..self.window]) < self.silence_rms {
            return None;
        }

        let w = self.window;
        let top = self.tau_max + 1;
        // Step 1+2: squared difference d(tau).
        self.diff[0] = 0.0;
        for tau in 1..=top {
            let mut acc = 0.0f32;
            let (a, b) = (&x[..w], &x[tau..tau + w]);
            for (p, q) in a.iter().zip(b) {
                let d = p - q;
                acc += d * d;
            }
            self.diff[tau] = acc;
        }
        // Step 3: cumulative mean normalised difference d'(tau).
        let mut running = 0.0f32;
        self.diff[0] = 1.0;
        for (tau, d) in self.diff.iter_mut().enumerate().take(top + 1).skip(1) {
            running += *d;
            *d = if running > 0.0 {
                *d * tau as f32 / running
            } else {
                1.0
            };
        }
        // Step 4: first dip below threshold, walked down to its local minimum.
        let mut chosen = None;
        let mut tau = self.tau_min;
        while tau < self.tau_max {
            if self.diff[tau] < self.threshold {
                while tau + 1 < self.tau_max && self.diff[tau + 1] < self.diff[tau] {
                    tau += 1;
                }
                chosen = Some(tau);
                break;
            }
            tau += 1;
        }
        let tau = chosen?;
        // Step 5: parabolic interpolation for sub-sample precision.
        let (s0, s1, s2) = (self.diff[tau - 1], self.diff[tau], self.diff[tau + 1]);
        let denom = s0 + s2 - 2.0 * s1;
        let shift = if denom.abs() > f32::EPSILON {
            (0.5 * (s0 - s2) / denom).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let period = tau as f32 + shift;
        let hz = self.sample_rate / period;
        Some(PitchEstimate {
            hz,
            clarity: (1.0 - s1).clamp(0.0, 1.0),
        })
    }
}

/// Mean of `samples` (0.0 for an empty slice).
pub(crate) fn mean(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.iter().sum::<f32>() / samples.len() as f32
}

/// Root-mean-square amplitude of `samples` (0.0 for an empty slice).
pub fn rms(samples: &[f32]) -> f32 {
    rms_around(samples, 0.0)
}

/// RMS of `samples` after removing their mean, so a DC offset (common on cheap
/// microphones) is not mistaken for sound.
pub fn ac_rms(samples: &[f32]) -> f32 {
    rms_around(samples, mean(samples))
}

/// RMS distance of `samples` from `center` (0.0 for an empty slice). For
/// slices too short to give their own mean; see [`ac_rms`].
pub(crate) fn rms_around(samples: &[f32], center: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| (s - center) * (s - center)).sum();
    (sum / samples.len() as f32).sqrt()
}

/// Convert a linear RMS amplitude to dBFS, floored at `-100` dB.
pub fn to_dbfs(rms: f32) -> f32 {
    if rms <= 1e-5 {
        -100.0
    } else {
        20.0 * rms.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine(hz: f32, sr: u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (TAU * hz * i as f32 / sr as f32).sin())
            .collect()
    }

    /// A voice-like tone: fundamental plus decaying harmonics.
    fn harmonic(hz: f32, sr: u32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f32 / sr as f32;
                (1..=6)
                    .map(|k| (TAU * hz * k as f32 * t).sin() * 0.5 / k as f32)
                    .sum()
            })
            .collect()
    }

    fn assert_within_1pct(found: f32, expected: f32) {
        let err = (found - expected).abs() / expected;
        assert!(
            err < 0.01,
            "expected {expected} Hz, got {found} Hz ({:.3}% off)",
            err * 100.0
        );
    }

    #[test]
    fn detects_pure_sines_across_voice_range() {
        for sr in [44_100u32, 48_000] {
            let mut yin = Yin::for_voice(sr);
            for hz in [
                82.41, 110.0, 146.83, 220.0, 261.63, 329.63, 440.0, 659.25, 880.0,
            ] {
                let x = sine(hz, sr, yin.frame_len(), 0.5);
                let est = yin
                    .detect(&x)
                    .unwrap_or_else(|| panic!("no pitch for {hz} Hz @ {sr}"));
                assert_within_1pct(est.hz, hz);
                assert!(est.clarity > 0.9, "clarity {} for {hz}", est.clarity);
            }
        }
    }

    #[test]
    fn detects_fundamental_of_harmonic_tone() {
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        for hz in [98.0, 196.0, 392.0] {
            let x = harmonic(hz, sr, yin.frame_len());
            let est = yin.detect(&x).expect("pitch");
            assert_within_1pct(est.hz, hz);
        }
    }

    #[test]
    fn quiet_and_short_input_give_none() {
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        assert!(yin.detect(&vec![0.0; yin.frame_len()]).is_none());
        assert!(
            yin.detect(&sine(220.0, sr, yin.frame_len(), 1e-4))
                .is_none()
        );
        assert!(yin.detect(&sine(220.0, sr, 100, 0.5)).is_none());
    }

    #[test]
    fn white_noise_is_not_voiced() {
        // Deterministic xorshift noise.
        let mut s = 0x1234_5678u32;
        let noise: Vec<f32> = (0..4096)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
            .collect();
        let mut yin = Yin::for_voice(48_000);
        assert!(yin.detect(&noise).is_none());
    }

    #[test]
    fn rms_and_dbfs() {
        let x = sine(440.0, 48_000, 48_000, 1.0);
        assert!((rms(&x) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
        assert!((to_dbfs(1.0)).abs() < 1e-6);
        assert!((to_dbfs(0.1) + 20.0).abs() < 1e-4);
        assert_eq!(to_dbfs(0.0), -100.0);
        assert_eq!(rms(&[]), 0.0);
    }

    // ---- robustness / property-style tests -------------------------------

    /// Tiny deterministic generator so the "random" tests are reproducible.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 40) as f32) / (1u64 << 24) as f32
        }
        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.next()
        }
    }

    fn sine_phase(hz: f32, sr: u32, n: usize, amp: f32, phase: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (TAU * hz * i as f32 / sr as f32 + phase).sin())
            .collect()
    }

    #[test]
    fn every_semitone_d2_to_c6_is_within_one_percent() {
        for sr in [44_100u32, 48_000] {
            let mut yin = Yin::for_voice(sr);
            for midi in 38..=84 {
                let hz = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
                let est = yin
                    .detect(&sine(hz, sr, yin.frame_len(), 0.4))
                    .unwrap_or_else(|| panic!("no pitch for midi {midi} ({hz:.1} Hz) @ {sr}"));
                assert_within_1pct(est.hz, hz);
            }
        }
    }

    #[test]
    fn random_frequency_phase_and_amplitude() {
        let mut rng = Lcg(42);
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        for _ in 0..300 {
            let hz = 70.0 * (1000.0f32 / 70.0).powf(rng.next());
            let amp = rng.range(0.01, 0.9);
            let phase = rng.range(0.0, TAU);
            let x = sine_phase(hz, sr, yin.frame_len(), amp, phase);
            let est = yin
                .detect(&x)
                .unwrap_or_else(|| panic!("no pitch for {hz:.2} Hz amp {amp:.3}"));
            assert_within_1pct(est.hz, hz);
        }
    }

    #[test]
    fn other_sample_rates() {
        for sr in [8_000u32, 11_025, 16_000, 22_050, 96_000] {
            let mut yin = Yin::for_voice(sr);
            for hz in [110.0, 220.0, 440.0] {
                let est = yin
                    .detect(&sine(hz, sr, yin.frame_len(), 0.4))
                    .unwrap_or_else(|| panic!("no pitch for {hz} @ {sr}"));
                assert_within_1pct(est.hz, hz);
            }
        }
    }

    #[test]
    fn dc_offset_is_ignored() {
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        let x: Vec<f32> = sine(220.0, sr, yin.frame_len(), 0.3)
            .iter()
            .map(|s| s + 0.4)
            .collect();
        assert_within_1pct(yin.detect(&x).expect("pitch").hz, 220.0);
        // A constant offset with no sound is silence, not a pitch.
        assert!(yin.detect(&vec![0.4; yin.frame_len()]).is_none());
        assert!(yin.detect(&vec![-0.2; yin.frame_len()]).is_none());
    }

    #[test]
    fn heavily_clipped_voice_is_still_found() {
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        for hz in [110.0, 196.0, 330.0] {
            let x: Vec<f32> = harmonic(hz, sr, yin.frame_len())
                .iter()
                .map(|s| (s * 8.0).clamp(-1.0, 1.0))
                .collect();
            assert_within_1pct(yin.detect(&x).expect("pitch").hz, hz);
        }
    }

    #[test]
    fn moderate_noise_does_not_move_the_estimate() {
        let mut rng = Lcg(7);
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        for hz in [130.8, 261.6, 523.3] {
            let x: Vec<f32> = sine(hz, sr, yin.frame_len(), 0.3)
                .iter()
                .map(|s| s + rng.range(-0.03, 0.03))
                .collect();
            assert_within_1pct(yin.detect(&x).expect("pitch").hz, hz);
        }
    }

    #[test]
    fn weak_fundamental_is_not_reported_an_octave_up() {
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        for f0 in [110.0f32, 165.0, 220.0] {
            let x: Vec<f32> = (0..yin.frame_len())
                .map(|i| {
                    let t = i as f32 / sr as f32;
                    0.15 * (TAU * f0 * t).sin()
                        + (2..=5)
                            .map(|k| 0.3 * (TAU * f0 * k as f32 * t).sin())
                            .sum::<f32>()
                })
                .collect();
            assert_within_1pct(yin.detect(&x).expect("pitch").hz, f0);
        }
    }

    #[test]
    fn non_finite_input_never_panics_or_reports_a_pitch() {
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        let n = yin.frame_len();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut x = sine(220.0, sr, n, 0.3);
            x[n / 2] = bad;
            if let Some(e) = yin.detect(&x) {
                assert!(e.hz.is_finite() && e.hz > 0.0);
            }
            assert!(yin.detect(&vec![bad; n]).is_none());
        }
    }

    #[test]
    fn silence_gate_can_be_raised() {
        let sr = 48_000;
        let mut yin = Yin::for_voice(sr);
        let x = sine(220.0, sr, yin.frame_len(), 0.01); // about -43 dBFS
        assert!(yin.detect(&x).is_some());
        yin.set_silence_db(-30.0);
        assert!(yin.detect(&x).is_none());
        yin.set_silence_db(f32::NAN);
        assert!(
            yin.detect(&x).is_some(),
            "NaN falls back to the default gate"
        );
    }

    #[test]
    fn ac_rms_removes_offset() {
        assert!(ac_rms(&[0.5; 100]) < 1e-6);
        let x = sine(440.0, 48_000, 48_000, 1.0);
        assert!((ac_rms(&x) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
        assert_eq!(ac_rms(&[]), 0.0);
    }
}
