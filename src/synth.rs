//! Sound generators: the reference sine tone and a synthetic "demo voice"
//! used when no microphone is available (and by the tests).

use std::f32::consts::TAU;

/// Phase-continuous sine oscillator with a click-free gain ramp.
#[derive(Debug, Clone)]
pub struct SineOsc {
    sample_rate: f32,
    phase: f32,
    gain: f32,
}

impl SineOsc {
    /// Gain change per sample: a ~10 ms fade at 48 kHz.
    const GAIN_STEP: f32 = 1.0 / 480.0;

    /// A sine oscillator at `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate as f32,
            phase: 0.0,
            gain: 0.0,
        }
    }

    /// Next sample of a sine at `hz`, fading toward `on ? 1 : 0` gain, scaled by `amp`.
    pub fn next_sample(&mut self, hz: f32, amp: f32, on: bool) -> f32 {
        let target = if on { 1.0 } else { 0.0 };
        if self.gain < target {
            self.gain = (self.gain + Self::GAIN_STEP).min(target);
        } else if self.gain > target {
            self.gain = (self.gain - Self::GAIN_STEP).max(target);
        }
        let s = (self.phase * TAU).sin() * amp * self.gain;
        self.phase = (self.phase + hz / self.sample_rate).fract();
        s
    }
}

/// What the demo voice is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DemoMode {
    /// Repeating soft-to-loud swells with a rest in between (the crescendo exercise).
    #[default]
    Swell,
    /// A steady, vibrato-tinged tone that fades in/out with the gate (humming, trills, matching).
    Steady,
    /// Unpitched breath noise that fades in/out with the gate (breathing exercise).
    Hiss,
    /// One soft-loud-soft swell per cycle (the swell-and-fade exercise).
    Arch,
}

impl DemoMode {
    /// Compact encoding for atomics.
    pub fn to_u32(self) -> u32 {
        match self {
            DemoMode::Swell => 0,
            DemoMode::Steady => 1,
            DemoMode::Hiss => 2,
            DemoMode::Arch => 3,
        }
    }

    /// Inverse of [`DemoMode::to_u32`] (unknown values fall back to `Swell`).
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => DemoMode::Steady,
            2 => DemoMode::Hiss,
            3 => DemoMode::Arch,
            _ => DemoMode::Swell,
        }
    }
}

/// A crude sung vowel: harmonics with a formant-ish tilt and a small
/// "singer's formant" bump near 3 kHz, 5.5 Hz vibrato, a little breath noise,
/// plus steady and hiss modes. Used when no microphone is available (and by tests).
#[derive(Debug, Clone)]
pub struct DemoVoice {
    sample_rate: f32,
    hz: f32,
    phase: f32,
    n: u64,
    swell_secs: f32,
    rest_secs: f32,
    noise: u32,
    mode: DemoMode,
    gate: bool,
    gain: f32,
    lp: f32,
}

impl DemoVoice {
    /// A voice at `hz` in [`DemoMode::Swell`].
    pub fn new(sample_rate: u32, hz: f32) -> Self {
        Self {
            sample_rate: sample_rate as f32,
            hz,
            phase: 0.0,
            n: 0,
            swell_secs: 8.0,
            rest_secs: 1.5,
            noise: 0x9E37_79B9,
            mode: DemoMode::Swell,
            gate: true,
            gain: 0.0,
            lp: 0.0,
        }
    }

    /// Set the base pitch.
    pub fn set_hz(&mut self, hz: f32) {
        if hz.is_finite() && hz > 0.0 {
            self.hz = hz;
        }
    }

    /// Length of each swell and the rest after it.
    pub fn set_cycle(&mut self, swell_secs: f32, rest_secs: f32) {
        self.swell_secs = swell_secs.max(0.5);
        self.rest_secs = rest_secs.max(0.0);
    }

    /// Choose the behaviour and whether the voice is currently sounding
    /// (the gate only matters for [`DemoMode::Steady`] and [`DemoMode::Hiss`]).
    pub fn set_mode(&mut self, mode: DemoMode, gate: bool) {
        self.mode = mode;
        self.gate = gate;
    }

    /// Start a new swell from silence.
    pub fn restart(&mut self) {
        self.n = 0;
    }

    fn white(&mut self) -> f32 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        (self.noise as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// One sample of the harmonic voice at amplitude `amp`, `pos` seconds into the note.
    fn voice(&mut self, amp: f32, pos: f32, dt: f32) -> f32 {
        let vibrato = 2f32.powf(0.25 * (TAU * 5.5 * pos).sin() / 12.0);
        self.phase = (self.phase + self.hz * vibrato * dt).fract();
        let mut s = 0.0;
        let mut k = 1;
        while k <= 30 && (self.hz * k as f32) < 6_000.0 {
            let f = self.hz * k as f32;
            let formant = 0.04 * (-((f - 3_000.0) / 700.0).powi(2)).exp();
            let tilt = 1.0 / (k * k) as f32 + formant;
            s += (TAU * self.phase * k as f32).sin() * tilt;
            k += 1;
        }
        let n = self.white();
        amp * (0.7 * s + 0.02 * n)
    }

    /// Next sample.
    pub fn next_sample(&mut self) -> f32 {
        let dt = 1.0 / self.sample_rate;
        match self.mode {
            DemoMode::Swell => {
                let cycle = self.swell_secs + self.rest_secs;
                // Integer sample clock: no float drift over long runs.
                let pos = (self.n as f64 / self.sample_rate as f64 % cycle as f64) as f32;
                self.n += 1;
                if pos >= self.swell_secs {
                    return 0.0004 * self.white();
                }
                // Exponential swell: ~-34 dB to ~-8 dB (a clear, steady ramp in dB).
                let amp = 0.02 * 20f32.powf(pos / self.swell_secs);
                self.voice(amp, pos, dt)
            }
            DemoMode::Arch => {
                let pos = (self.n as f64 / self.sample_rate as f64) as f32;
                self.n += 1;
                let x = pos / self.swell_secs;
                if !self.gate || x >= 1.0 {
                    return 0.0004 * self.white();
                }
                // About 18 dB up and down again, with soft edges.
                let amp = 0.012 * 8f32.powf(1.0 - (2.0 * x - 1.0).abs());
                self.voice(amp, pos, dt)
            }
            DemoMode::Steady | DemoMode::Hiss => {
                let target = if self.gate { 1.0 } else { 0.0 };
                let step = dt / 0.03; // 30 ms fades
                self.gain = if self.gain < target {
                    (self.gain + step).min(target)
                } else {
                    (self.gain - step).max(target)
                };
                let pos = (self.n as f64 / self.sample_rate as f64) as f32;
                self.n += 1;
                if self.gain <= 0.0 {
                    // Room tone (about -70 dBFS), so calibration has something to measure.
                    return 0.0004 * self.white();
                }
                if self.mode == DemoMode::Steady {
                    self.voice(0.06 * self.gain, pos, dt)
                } else {
                    // Gently low-passed noise, like a hissed "sss" heard through a mic.
                    let w = self.white();
                    self.lp += 0.7 * (w - self.lp);
                    0.09 * self.gain * (0.6 * self.lp + 0.4 * w)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_fades_in_and_out_without_jumps() {
        let mut osc = SineOsc::new(48_000);
        let mut prev = 0.0f32;
        let mut max_jump = 0.0f32;
        for i in 0..4800 {
            let s = osc.next_sample(440.0, 0.5, i < 2400);
            max_jump = max_jump.max((s - prev).abs());
            prev = s;
        }
        assert!(prev.abs() < 1e-6, "should be silent after fade-out");
        // 440 Hz at amp 0.5: max natural step is ~2π·440/48000·0.5 ≈ 0.029.
        assert!(max_jump < 0.035, "click detected: {max_jump}");
    }

    #[test]
    fn steady_and_hiss_follow_the_gate() {
        for mode in [DemoMode::Steady, DemoMode::Hiss] {
            let mut v = DemoVoice::new(48_000, 200.0);
            v.set_mode(mode, false);
            assert!(
                (0..4800).all(|_| v.next_sample().abs() <= 0.0004),
                "{mode:?} silent while gated off"
            );
            v.set_mode(mode, true);
            let on: Vec<f32> = (0..9600).map(|_| v.next_sample()).collect();
            let peak = on[4800..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak > 0.02, "{mode:?} audible, peak {peak}");
            assert!(on.iter().all(|s| s.is_finite() && s.abs() < 1.0));
            v.set_mode(mode, false);
            let tail: Vec<f32> = (0..4800).map(|_| v.next_sample()).collect();
            assert!(
                tail[3000..].iter().all(|s| s.abs() <= 0.0004),
                "{mode:?} faded out"
            );
        }
    }

    #[test]
    fn mode_encoding_round_trips() {
        for m in [
            DemoMode::Swell,
            DemoMode::Steady,
            DemoMode::Hiss,
            DemoMode::Arch,
        ] {
            assert_eq!(DemoMode::from_u32(m.to_u32()), m);
        }
        assert_eq!(DemoMode::from_u32(99), DemoMode::Swell);
    }

    #[test]
    fn demo_voice_rests_between_swells() {
        let mut v = DemoVoice::new(1000, 200.0);
        v.set_cycle(1.0, 1.0);
        let swell: Vec<f32> = (0..1000).map(|_| v.next_sample()).collect();
        let rest: Vec<f32> = (0..1000).map(|_| v.next_sample()).collect();
        assert!(swell.iter().any(|s| s.abs() > 0.05));
        assert!(rest.iter().all(|s| s.abs() <= 0.0004), "only room tone");
    }
}
