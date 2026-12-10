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

/// A crude sung vowel: harmonics with a formant-ish tilt, 5.5 Hz vibrato,
/// a soft-to-loud swell, a little breath noise, and a short rest between swells.
#[derive(Debug, Clone)]
pub struct DemoVoice {
    sample_rate: f32,
    hz: f32,
    phase: f32,
    n: u64,
    swell_secs: f32,
    rest_secs: f32,
    noise: u32,
}

impl DemoVoice {
    pub fn new(sample_rate: u32, hz: f32) -> Self {
        Self {
            sample_rate: sample_rate as f32,
            hz,
            phase: 0.0,
            n: 0,
            swell_secs: 8.0,
            rest_secs: 1.5,
            noise: 0x9E37_79B9,
        }
    }

    /// Set the base pitch.
    pub fn set_hz(&mut self, hz: f32) {
        self.hz = hz;
    }

    /// Length of each swell and the rest after it.
    pub fn set_cycle(&mut self, swell_secs: f32, rest_secs: f32) {
        self.swell_secs = swell_secs.max(0.5);
        self.rest_secs = rest_secs.max(0.0);
    }

    /// Start a new swell from silence.
    pub fn restart(&mut self) {
        self.n = 0;
    }

    pub fn next_sample(&mut self) -> f32 {
        let dt = 1.0 / self.sample_rate;
        let cycle = self.swell_secs + self.rest_secs;
        // Integer sample clock: no float drift over long runs.
        let pos = (self.n as f64 / self.sample_rate as f64 % cycle as f64) as f32;
        self.n += 1;
        if pos >= self.swell_secs {
            return 0.0;
        }
        let x = pos / self.swell_secs;
        // Exponential swell: ~-34 dB to ~-8 dB (a clear, steady ramp in dB).
        let amp = 0.02 * 20f32.powf(x);
        let vibrato = 2f32.powf(0.25 * (TAU * 5.5 * pos).sin() / 12.0);
        self.phase = (self.phase + self.hz * vibrato * dt).fract();
        let mut s = 0.0;
        for k in 1..=8 {
            let tilt = 1.0 / (k * k) as f32;
            s += (TAU * self.phase * k as f32).sin() * tilt;
        }
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        let n = (self.noise as f32 / u32::MAX as f32) * 2.0 - 1.0;
        amp * (0.7 * s + 0.02 * n)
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
    fn demo_voice_rests_between_swells() {
        let mut v = DemoVoice::new(1000, 200.0);
        v.set_cycle(1.0, 1.0);
        let swell: Vec<f32> = (0..1000).map(|_| v.next_sample()).collect();
        let rest: Vec<f32> = (0..1000).map(|_| v.next_sample()).collect();
        assert!(swell.iter().any(|s| s.abs() > 0.05));
        assert!(rest.iter().all(|s| *s == 0.0));
    }
}
