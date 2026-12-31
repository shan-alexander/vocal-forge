//! A small FFT and the resonance heuristic built on it.
//!
//! **Resonance heuristic (uncalibrated).** Two cheap, well-known cues:
//!
//! * the *singer's-formant ratio*: energy in roughly 2–4 kHz relative to the
//!   energy of the whole voice band (80 Hz – 8 kHz), in dB. A ringing, forward
//!   tone has noticeably more of its energy up there than a dull or breathy one;
//! * the *harmonic-to-noise ratio* (HNR) estimated from YIN's clarity: a clean,
//!   well-supported tone is more periodic than a breathy one.
//!
//! [`resonance_score`] maps both onto 0–100. The constants are reasonable
//! starting points, **not** validated against teacher ratings, which is why the
//! UI calls it a "resonance estimate" and the roadmap lists calibration.

use std::f32::consts::TAU;

/// Lower edge of the singer's-formant band, Hz.
pub const RING_LO_HZ: f32 = 2_000.0;
/// Upper edge of the singer's-formant band, Hz.
pub const RING_HI_HZ: f32 = 4_000.0;
/// Voice band used as the denominator, Hz.
pub const VOICE_BAND_HZ: (f32, f32) = (80.0, 8_000.0);

/// Reusable in-place radix-2 Cooley-Tukey FFT with precomputed twiddle tables.
#[derive(Debug, Clone)]
pub(crate) struct Radix2Fft {
    n: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
}

impl Radix2Fft {
    /// Plan an FFT of `n` points, rounded up to a power of two (minimum 16).
    pub(crate) fn new(n: usize) -> Self {
        let n = n.max(16).next_power_of_two();
        let cos = (0..n / 2)
            .map(|k| (TAU * k as f32 / n as f32).cos())
            .collect();
        let sin = (0..n / 2)
            .map(|k| -(TAU * k as f32 / n as f32).sin())
            .collect();
        Self { n, cos, sin }
    }

    /// Transform length in samples.
    pub(crate) fn len(&self) -> usize {
        self.n
    }

    /// Forward complex DFT in place on separate real and imaginary buffers of length `self.len()`.
    pub(crate) fn forward(&self, re: &mut [f32], im: &mut [f32]) {
        let n = self.n;
        debug_assert_eq!(re.len(), n);
        debug_assert_eq!(im.len(), n);
        // Bit reversal.
        let bits = n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * step], self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            len *= 2;
        }
    }
}

/// Reusable radix-2 FFT with a Hann window.
#[derive(Debug, Clone)]
pub struct Spectrum {
    fft: Radix2Fft,
    window: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Spectrum {
    /// An FFT of `n` points; `n` is rounded up to a power of two (minimum 16).
    pub fn new(n: usize) -> Self {
        let fft = Radix2Fft::new(n);
        let n = fft.len();
        let window = (0..n)
            .map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos())
            .collect();
        Self {
            fft,
            window,
            re: vec![0.0; n],
            im: vec![0.0; n],
        }
    }

    /// Transform length in samples.
    pub fn len(&self) -> usize {
        self.fft.len()
    }

    /// Always false (the transform has at least 16 points).
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Windowed power spectrum of the **last** `len()` samples (zero-padded at
    /// the front if fewer are given). Fills `power[0..=n/2]`.
    ///
    /// The mean of the finite samples (a DC offset, common with cheap
    /// microphones and interfaces) is subtracted first, so it does not leak
    /// through the window into the lowest bins. At high sample rates those
    /// bins fall inside the voice band: at 384 kHz with 4096 points, bin 1 is
    /// 93.75 Hz. Non-finite samples count as zero, as before.
    pub fn power(&mut self, samples: &[f32], power: &mut Vec<f32>) {
        let n = self.fft.len();
        let take = samples.len().min(n);
        let src = &samples[samples.len() - take..];
        let pad = n - take;
        let (sum, count) = src
            .iter()
            .filter(|v| v.is_finite())
            .fold((0.0f64, 0usize), |(s, c), &v| (s + f64::from(v), c + 1));
        let dc = if count == 0 {
            0.0
        } else {
            (sum / count as f64) as f32
        };
        for i in 0..n {
            let v = if i < pad { 0.0 } else { src[i - pad] };
            self.re[i] = if v.is_finite() && i >= pad {
                (v - dc) * self.window[i]
            } else {
                0.0
            };
            self.im[i] = 0.0;
        }
        self.fft.forward(&mut self.re, &mut self.im);
        power.clear();
        power.extend((0..=n / 2).map(|k| self.re[k] * self.re[k] + self.im[k] * self.im[k]));
    }

    /// Singer's-formant ratio in dB for the last `len()` samples at `sample_rate`:
    /// `10·log10(E[2–4 kHz] / E[80 Hz–8 kHz])`. `None` if the band is above Nyquist
    /// or there's no energy.
    pub fn ring_db(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
        scratch: &mut Vec<f32>,
    ) -> Option<f32> {
        let nyq = sample_rate as f32 / 2.0;
        if nyq <= RING_LO_HZ + 200.0 {
            return None;
        }
        self.power(samples, scratch);
        let bin = |hz: f32| {
            ((hz / sample_rate as f32 * self.fft.len() as f32).round() as usize)
                .min(self.fft.len() / 2)
        };
        let sum = |lo: f32, hi: f32| -> f32 { scratch[bin(lo)..=bin(hi.min(nyq))].iter().sum() };
        let ring = sum(RING_LO_HZ, RING_HI_HZ.min(nyq));
        let total = sum(VOICE_BAND_HZ.0, VOICE_BAND_HZ.1);
        if total <= 1e-12 || ring <= 0.0 {
            return None;
        }
        Some(10.0 * (ring / total).log10())
    }
}

/// Harmonic-to-noise ratio in dB from a YIN clarity (`1 − aperiodicity`), 0–30 dB.
pub fn hnr_from_clarity(clarity: f32) -> f32 {
    let c = clarity.clamp(0.0, 1.0);
    let ap = (1.0 - c).max(1e-3);
    (10.0 * (c / ap).log10()).clamp(0.0, 30.0)
}

/// Map ring ratio (dB) and HNR (dB) to a 0–100 resonance estimate.
///
/// * ring: −35 dB → 0, −8 dB → full marks (60 % weight);
/// * HNR: 0 dB → 0, 25 dB → full marks (40 % weight).
pub fn resonance_score(ring_db: f32, hnr_db: f32) -> f32 {
    let ring = ((ring_db + 35.0) / 27.0).clamp(0.0, 1.0);
    let hnr = (hnr_db / 25.0).clamp(0.0, 1.0);
    100.0 * (0.6 * ring + 0.4 * hnr)
}

/// A frequency's bin index for a transform of `n` points (test helper / debugging).
pub fn bin_of(hz: f32, sample_rate: u32, n: usize) -> usize {
    (hz / sample_rate as f32 * n as f32).round() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, sr: u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (TAU * hz * i as f32 / sr as f32).sin())
            .collect()
    }

    #[test]
    fn fft_finds_the_right_bin() {
        let sr = 48_000;
        let mut sp = Spectrum::new(2048);
        let mut p = Vec::new();
        for hz in [375.0f32, 1500.0, 6000.0] {
            // chosen to land exactly on bins: k * sr / n
            sp.power(&tone(hz, sr, 2048, 0.5), &mut p);
            let peak = p
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .unwrap()
                .0;
            assert_eq!(peak, bin_of(hz, sr, 2048), "{hz}");
        }
        assert_eq!(p.len(), 1025);
        assert_eq!(sp.len(), 2048);
    }

    #[test]
    fn parseval_holds_for_the_unwindowed_energy_scale() {
        // Energy in the spectrum is proportional to energy in the time signal.
        let sr = 48_000;
        let mut sp = Spectrum::new(1024);
        let mut p = Vec::new();
        sp.power(&tone(1000.0, sr, 1024, 1.0), &mut p);
        let e1: f32 = p.iter().sum();
        sp.power(&tone(1000.0, sr, 1024, 0.5), &mut p);
        let e2: f32 = p.iter().sum();
        assert!((e1 / e2 - 4.0).abs() < 0.01, "{}", e1 / e2);
    }

    #[test]
    fn rounds_up_to_power_of_two_and_pads_short_input() {
        let mut sp = Spectrum::new(1000);
        assert_eq!(sp.len(), 1024);
        let mut p = Vec::new();
        sp.power(&tone(1000.0, 48_000, 100, 0.5), &mut p); // shorter than n: zero-padded
        assert_eq!(p.len(), 513);
        assert!(p.iter().all(|v| v.is_finite()));
        sp.power(&[], &mut p);
        assert!(p.iter().all(|v| *v == 0.0));
        assert!(Spectrum::new(0).len() >= 16);
    }

    #[test]
    fn non_finite_samples_are_ignored() {
        let mut sp = Spectrum::new(256);
        let mut x = tone(500.0, 48_000, 256, 0.5);
        x[10] = f32::NAN;
        x[20] = f32::INFINITY;
        let mut p = Vec::new();
        sp.power(&x, &mut p);
        assert!(p.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn ring_ratio_tracks_energy_in_the_formant_band() {
        let sr = 48_000;
        let mut sp = Spectrum::new(4096);
        let mut scratch = Vec::new();
        // Equal-amplitude 440 Hz and 3 kHz: about half the energy is in the band.
        let both: Vec<f32> = tone(440.0, sr, 4096, 0.4)
            .iter()
            .zip(tone(3000.0, sr, 4096, 0.4))
            .map(|(a, b)| a + b)
            .collect();
        let r = sp.ring_db(&both, sr, &mut scratch).unwrap();
        assert!((r + 3.0).abs() < 0.5, "{r}");
        // A dull tone has far less.
        let dull = sp
            .ring_db(&tone(220.0, sr, 4096, 0.4), sr, &mut scratch)
            .unwrap();
        assert!(dull < -30.0, "{dull}");
        // A ringing one (all energy in the band) approaches 0 dB.
        let ringing = sp
            .ring_db(&tone(3000.0, sr, 4096, 0.4), sr, &mut scratch)
            .unwrap();
        assert!(ringing > -1.0, "{ringing}");
        // Silence, and rates too low to contain the band, give None.
        assert!(sp.ring_db(&vec![0.0; 4096], sr, &mut scratch).is_none());
        assert!(
            sp.ring_db(&tone(220.0, 4000, 4096, 0.4), 4000, &mut scratch)
                .is_none()
        );
    }

    #[test]
    fn dc_offset_does_not_change_the_ring_ratio() {
        // A 220 Hz note plus a 3 kHz partial, with and without a DC offset.
        // Before the offset was removed, at 384 kHz (93.75 Hz bins, so bin 1
        // is inside the 80 Hz–8 kHz band) a 0.5 offset moved the ratio by
        // about 12 dB; at 48 kHz the offset only reached bins below 80 Hz.
        for sr in [48_000, 96_000, 192_000, 384_000] {
            let mut sp = Spectrum::new(4096);
            let mut scratch = Vec::new();
            let note: Vec<f32> = tone(220.0, sr, 4096, 0.4)
                .iter()
                .zip(tone(3000.0, sr, 4096, 0.1))
                .map(|(a, b)| a + b)
                .collect();
            let clean = sp.ring_db(&note, sr, &mut scratch).unwrap();
            for offset in [0.1, 0.5, -0.3] {
                let shifted: Vec<f32> = note.iter().map(|v| v + offset).collect();
                let r = sp.ring_db(&shifted, sr, &mut scratch).unwrap();
                assert!(
                    (r - clean).abs() < 0.1,
                    "{sr} Hz, offset {offset}: {r} dB vs {clean} dB"
                );
            }
        }
    }

    #[test]
    fn a_constant_signal_has_no_energy() {
        let mut sp = Spectrum::new(1024);
        let mut p = Vec::new();
        sp.power(&[0.25; 1024], &mut p);
        assert!(p.iter().all(|v| *v < 1e-9), "{:?}", &p[..4]);
        let mut scratch = Vec::new();
        assert!(sp.ring_db(&[0.25; 4096], 48_000, &mut scratch).is_none());
    }

    #[test]
    fn hnr_and_score_mappings() {
        assert_eq!(hnr_from_clarity(0.0), 0.0);
        assert!((hnr_from_clarity(0.5) - 0.0).abs() < 1e-4);
        assert!(hnr_from_clarity(0.99) > 19.0);
        assert_eq!(hnr_from_clarity(1.0), 30.0);
        assert_eq!(hnr_from_clarity(f32::NAN.max(2.0)), 30.0);
        assert_eq!(resonance_score(-60.0, 0.0), 0.0);
        assert_eq!(resonance_score(0.0, 40.0), 100.0);
        let mid = resonance_score(-21.5, 12.5);
        assert!((mid - 50.0).abs() < 1e-3, "{mid}");
        // Monotonic in both inputs.
        assert!(resonance_score(-20.0, 10.0) > resonance_score(-25.0, 10.0));
        assert!(resonance_score(-20.0, 15.0) > resonance_score(-20.0, 10.0));
    }
}
