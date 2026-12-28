//! Fundamental-frequency estimation with the YIN algorithm.
//!
//! This is a small, allocation-light, pure-Rust implementation of
//! de Cheveigné & Kawahara, "YIN, a fundamental frequency estimator for
//! speech and music" (JASA 2002): the squared-difference function, the
//! cumulative-mean-normalised difference (CMND), an absolute threshold,
//! and parabolic interpolation around the chosen lag.

use crate::spectrum::Radix2Fft;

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
    /// Set by [`Yin::for_range`]: check longer lags before trusting a low note,
    /// and report nothing outside the advertised limits.
    range_guard: bool,
    diff: Vec<f32>,
    fft: Radix2Fft,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Yin {
    /// Lowest frequency the default voice detector looks for (below a bass's E2).
    pub const DEFAULT_MIN_HZ: f32 = 60.0;
    /// Highest frequency the default voice detector looks for (around C6).
    pub const DEFAULT_MAX_HZ: f32 = 1100.0;

    /// Lowest frequency the range-training detector looks for (about F#1).
    pub const RANGE_MIN_HZ: f32 = 45.0;
    /// Highest frequency the range-training detector reports (about F#6).
    pub const RANGE_MAX_HZ: f32 = 1500.0;
    /// It searches this high so that a note just above the ceiling is
    /// rejected rather than reported an octave down.
    const RANGE_SEARCH_HZ: f32 = 2200.0;
    /// Above this pitch the short lags are too coarsely sampled to compare periods,
    /// and a sung fundamental is rarely weak.
    const GUARD_BELOW_HZ: f32 = 600.0;

    /// A detector for range training, where the octave matters: it listens
    /// lower and higher than [`Yin::for_voice`], and before trusting a lag it
    /// checks whether twice that lag repeats much better, so a low note with a
    /// weak fundamental is not reported an octave up.
    ///
    /// It costs about 1.8 times as much per frame as [`Yin::for_voice`].
    ///
    /// ```
    /// use vocal_forge::pitch::Yin;
    /// let mut yin = Yin::for_range(48_000);
    /// // A G1 (49 Hz), below what the everyday detector looks for.
    /// let x: Vec<f32> = (0..yin.frame_len())
    ///     .map(|i| (std::f32::consts::TAU * 49.0 * i as f32 / 48_000.0).sin())
    ///     .collect();
    /// assert!((yin.detect(&x).unwrap().hz - 49.0).abs() < 0.5);
    /// ```
    pub fn for_range(sample_rate: u32) -> Self {
        let mut yin = Self::new(sample_rate, Self::RANGE_MIN_HZ, Self::RANGE_SEARCH_HZ, 0.15);
        yin.range_guard = true;
        yin
    }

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
        let fft = Radix2Fft::new(window + tau_max + 1);
        let fft_len = fft.len();
        Self {
            sample_rate: sr,
            threshold,
            tau_min,
            tau_max,
            window,
            silence_rms: 1e-3,
            range_guard: false,
            diff: vec![0.0; tau_max + 2],
            fft,
            re: vec![0.0; fft_len],
            im: vec![0.0; fft_len],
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
        let w = self.window;
        let dc = mean(&x[..w]);
        let rms = rms_around(&x[..w], dc);
        if !rms.is_finite() || rms < self.silence_rms {
            return None;
        }

        let top = self.tau_max + 1;
        // Step 1+2: squared difference d(tau) = E0 + E(tau) - 2*R(tau) via FFT
        // cross-correlation (YIN paper, Section II.B, Eq. 7). Subtracting the
        // window mean leaves every difference x[j] - x[j + tau] unchanged while
        // preventing DC offset from swamping the energy terms.
        if !self.fill_squared_diff(x, w, top, dc) {
            return None;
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
                if self.range_guard {
                    // A low note's dip is wide and noise ripples it, so take the
                    // bottom of the whole dip rather than its first ripple.
                    let end = (tau..self.tau_max)
                        .find(|&t| self.diff[t] >= self.threshold)
                        .unwrap_or(self.tau_max);
                    tau = (tau..end)
                        .min_by(|&a, &b| self.diff[a].total_cmp(&self.diff[b]))
                        .unwrap_or(tau);
                }
                chosen = Some(tau);
                break;
            }
            tau += 1;
        }
        let mut tau = chosen?;
        if self.range_guard && self.sample_rate / (2.0 * tau as f32) < Self::GUARD_BELOW_HZ {
            tau = self.longer_period(tau);
        }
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
        // A dip still falling at the last lag belongs to a note below the floor.
        if self.range_guard && (hz > Self::RANGE_MAX_HZ || tau + 1 >= self.tau_max) {
            return None;
        }
        Some(PitchEstimate {
            hz,
            clarity: (1.0 - s1).clamp(0.0, 1.0),
        })
    }

    /// Compute `self.diff[1..=top]` via a packed real-to-complex FFT cross-correlation.
    /// Returns `false` if any sample in `x[..w + top]` is non-finite.
    fn fill_squared_diff(&mut self, x: &[f32], w: usize, top: usize, dc: f32) -> bool {
        let len = w + top;
        let n = self.fft.len();
        // Pack a[j] = centered[j] (j < w) into re, b[j] = centered[j] (j < len) into im.
        for j in 0..w {
            let c = x[j] - dc;
            self.re[j] = c;
            self.im[j] = c;
        }
        for j in w..len {
            self.re[j] = 0.0;
            self.im[j] = x[j] - dc;
        }
        self.re[len..n].fill(0.0);
        self.im[len..n].fill(0.0);

        // Sliding window energies in f64 to avoid cumulative drift.
        let mut e0 = 0.0f64;
        for &v in &self.im[..w] {
            let vf = v as f64;
            e0 += vf * vf;
        }
        let mut e_tau = e0;
        self.diff[0] = 0.0;
        for tau in 1..=top {
            let out = self.im[tau - 1] as f64;
            let inc = self.im[w + tau - 1] as f64;
            e_tau += inc * inc - out * out;
            self.diff[tau] = (e0 + e_tau) as f32;
        }
        if !e_tau.is_finite() {
            return false;
        }

        // Forward FFT of z = a + i*b, unpack conj(A* * B) so a second forward
        // FFT computes N * Re(IFFT(A* * B)) = N * (a ★ b).
        self.fft.forward(&mut self.re, &mut self.im);
        self.re[0] *= self.im[0];
        self.im[0] = 0.0;
        let half = n / 2;
        self.re[half] *= self.im[half];
        self.im[half] = 0.0;
        for k in 1..half {
            let mirror = n - k;
            let (r1, i1) = (self.re[k], self.im[k]);
            let (r2, i2) = (self.re[mirror], self.im[mirror]);
            let ar = 0.5 * (r1 + r2);
            let ai = 0.5 * (i1 - i2);
            let br = 0.5 * (i1 + i2);
            let bi = 0.5 * (r2 - r1);
            let cr = ar * br + ai * bi;
            let ci = ar * bi - ai * br;
            // Store conj(C[k]) at k and conj(C[mirror]) = C[k] at mirror.
            self.re[k] = cr;
            self.im[k] = -ci;
            self.re[mirror] = cr;
            self.im[mirror] = ci;
        }
        self.fft.forward(&mut self.re, &mut self.im);

        let two_over_n = 2.0 / n as f32;
        for tau in 1..=top {
            self.diff[tau] = (self.diff[tau] - two_over_n * self.re[tau]).max(0.0);
        }
        true
    }

    /// If the lag near twice (or three times) `tau` repeats far better than
    /// `tau` does, `tau` was a harmonic and the longer lag is the period.
    fn longer_period(&self, tau: usize) -> usize {
        let here = self.diff[tau];
        let mut best = tau;
        for multiple in [2, 3] {
            let centre = tau * multiple;
            let slack = (centre / 32).max(2);
            let lo = centre - slack;
            let hi = (centre + slack).min(self.tau_max - 1);
            if lo > hi {
                break;
            }
            let near = (lo..=hi)
                .min_by(|&a, &b| self.diff[a].total_cmp(&self.diff[b]))
                .unwrap_or(lo);
            let d = self.diff[near];
            if d < 0.5 * self.diff[best] && here - d > 0.01 {
                best = near;
            }
        }
        best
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

    /// Note number to Hz, for readable test tables.
    fn midi(m: i32) -> f32 {
        440.0 * 2f32.powf((m as f32 - 69.0) / 12.0)
    }

    /// A tone with the given harmonic amplitudes and a little white noise.
    fn partials(hz: f32, sr: u32, n: usize, amps: &[f32], noise: f32) -> Vec<f32> {
        let mut seed = 12_345u32;
        (0..n)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let white = (seed >> 16) as f32 / 32_768.0 - 1.0;
                let t = i as f32 / sr as f32;
                let tone: f32 = amps
                    .iter()
                    .enumerate()
                    .map(|(k, a)| a * (TAU * hz * (k + 1) as f32 * t).sin())
                    .sum();
                0.2 * tone + noise * white
            })
            .collect()
    }

    const SINE: &[f32] = &[1.0];
    const VOICE: &[f32] = &[1.0, 0.5, 0.33, 0.25, 0.2];
    const WEAK_FUNDAMENTAL: &[f32] = &[0.1, 1.0, 0.2, 0.3];
    const NO_FUNDAMENTAL: &[f32] = &[0.0, 1.0, 0.8, 0.5];

    #[test]
    fn range_detector_covers_g1_to_f6_in_the_right_octave() {
        for sr in [44_100u32, 48_000] {
            let mut yin = Yin::for_range(sr);
            let n = yin.frame_len();
            for noise in [0.005, 0.04] {
                for note in 31..=89 {
                    for amps in [SINE, VOICE] {
                        let x = partials(midi(note), sr, n, amps, noise);
                        let hz = yin.detect(&x).expect("pitch").hz;
                        let cents = 1200.0 * (hz / midi(note)).log2();
                        assert!(
                            cents.abs() < 30.0,
                            "{sr} note {note} noise {noise}: {cents:.0}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn low_notes_with_a_weak_or_missing_fundamental_keep_their_octave() {
        for sr in [44_100u32, 48_000] {
            let mut yin = Yin::for_range(sr);
            let n = yin.frame_len();
            // C2 up to C4.
            for note in 36..=60 {
                for amps in [WEAK_FUNDAMENTAL, NO_FUNDAMENTAL] {
                    let x = partials(midi(note), sr, n, amps, 0.005);
                    assert_within_1pct(yin.detect(&x).expect("pitch").hz, midi(note));
                }
            }
        }
        // The everyday detector reads the same weak-fundamental C2 an octave up.
        let mut everyday = Yin::for_voice(48_000);
        let x = partials(
            midi(36),
            48_000,
            everyday.frame_len(),
            WEAK_FUNDAMENTAL,
            0.005,
        );
        assert_within_1pct(everyday.detect(&x).expect("pitch").hz, midi(37 + 11));
    }

    #[test]
    fn range_detector_reports_nothing_outside_its_limits() {
        for sr in [44_100u32, 48_000] {
            let mut yin = Yin::for_range(sr);
            let n = yin.frame_len();
            // Below the floor (E1, F1) and above the ceiling (G6, G#6).
            for note in [28, 29, 91, 92] {
                for amps in [SINE, VOICE] {
                    let x = partials(midi(note), sr, n, amps, 0.005);
                    assert_eq!(yin.detect(&x), None, "{sr} note {note}");
                }
            }
        }
    }

    #[test]
    fn fft_squared_diff_matches_direct_formula() {
        let sr = 48_000;
        for mut yin in [Yin::for_voice(sr), Yin::for_range(sr)] {
            let need = yin.frame_len();
            let w = yin.window;
            let top = yin.tau_max + 1;

            // Harmonic tone + large DC offset + small noise.
            let mut rng = Lcg(0x5eed_cafe);
            let x: Vec<f32> = (0..need)
                .map(|i| {
                    let t = i as f32 / sr as f32;
                    5.0 + 0.02 * (TAU * 146.83 * t).sin()
                        + 0.01 * (TAU * 293.66 * t).sin()
                        + 0.002 * rng.range(-1.0, 1.0)
                })
                .collect();

            let dc = mean(&x[..w]);
            assert!(yin.fill_squared_diff(&x, w, top, dc));

            let mut max_ref = 0.0f32;
            let mut max_err = 0.0f32;
            for tau in 1..=top {
                let direct: f32 = x[..w]
                    .iter()
                    .zip(&x[tau..tau + w])
                    .map(|(a, b)| {
                        let d = a - b;
                        d * d
                    })
                    .sum();
                max_ref = max_ref.max(direct);
                max_err = max_err.max((yin.diff[tau] - direct).abs());
            }
            assert!(
                max_err <= max_ref * 1e-4,
                "FFT d(tau) drifted from direct sum: max_err={max_err}, max_ref={max_ref}"
            );
        }
    }

    #[test]
    fn non_finite_sample_in_tail_returns_none() {
        let mut yin = Yin::for_voice(48_000);
        let mut x = harmonic(220.0, 48_000, yin.frame_len());
        let tail_idx = yin.window + 10;
        x[tail_idx] = f32::NAN;
        assert!(yin.detect(&x).is_none());
        x[tail_idx] = f32::INFINITY;
        assert!(yin.detect(&x).is_none());
    }
}
