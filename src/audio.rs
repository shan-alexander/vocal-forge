//! Audio I/O with cpal: microphone capture, a synthetic demo input, and the
//! reference-tone output stream.
//!
//! Everything here returns a `Result<_, String>` instead of panicking, so the
//! app keeps running (with a clear message) on machines without audio devices.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};

use crate::synth::{DemoVoice, SineOsc};

/// Keep at most this many seconds of unread input (older audio is dropped).
const MAX_QUEUED_SECS: usize = 3;

/// A source of mono f32 samples for the tracker.
pub trait InputSource {
    /// Take all samples captured since the last call.
    fn drain(&self) -> Vec<f32>;
    fn sample_rate(&self) -> u32;
    /// Human-readable description shown in the status bar.
    fn label(&self) -> String;
    /// A runtime error reported by the stream, if any.
    fn error(&self) -> Option<String> {
        None
    }
    /// Retune a synthetic source (no-op for a real microphone).
    fn set_demo_hz(&self, _hz: f32) {}
    /// Restart a synthetic source's swell so it lines up with an attempt (no-op for a mic).
    fn restart_demo(&self, _swell_secs: f32) {}
    /// Whether this is the synthetic demo voice rather than a real device.
    fn is_demo(&self) -> bool {
        false
    }
}

#[derive(Clone)]
struct Queue {
    buf: Arc<Mutex<Vec<f32>>>,
    cap: usize,
}

impl Queue {
    fn new(sample_rate: u32) -> Self {
        let cap = sample_rate as usize * MAX_QUEUED_SECS;
        Self {
            buf: Arc::new(Mutex::new(Vec::with_capacity(cap))),
            cap,
        }
    }

    fn push(&self, samples: impl IntoIterator<Item = f32>) {
        let Ok(mut b) = self.buf.lock() else { return };
        b.extend(samples);
        if b.len() > self.cap {
            let excess = b.len() - self.cap;
            b.drain(..excess);
        }
    }

    fn drain(&self) -> Vec<f32> {
        self.buf
            .lock()
            .map(|mut b| std::mem::take(&mut *b))
            .unwrap_or_default()
    }
}

type ErrorSlot = Arc<Mutex<Option<String>>>;

fn error_callback(slot: &ErrorSlot) -> impl FnMut(cpal::Error) + Send + 'static {
    let slot = slot.clone();
    move |e: cpal::Error| {
        if let Ok(mut s) = slot.lock() {
            *s = Some(e.to_string());
        }
    }
}

/// Live microphone capture from the default input device (downmixed to mono).
pub struct MicInput {
    _stream: cpal::Stream,
    sample_rate: u32,
    device_name: String,
    queue: Queue,
    error: ErrorSlot,
}

impl MicInput {
    /// Open the default input device. Fails cleanly if there is none.
    pub fn open() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| "No microphone found (no default input device).".to_owned())?;
        let device_name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| "default input".to_owned());
        let supported = device
            .default_input_config()
            .map_err(|e| format!("Microphone \"{device_name}\" is not usable: {e}"))?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let sample_rate = config.sample_rate;
        let queue = Queue::new(sample_rate);
        let error: ErrorSlot = Arc::default();

        let stream = match format {
            SampleFormat::F32 => build_input::<f32>(&device, &config, &queue, &error),
            SampleFormat::I16 => build_input::<i16>(&device, &config, &queue, &error),
            SampleFormat::U16 => build_input::<u16>(&device, &config, &queue, &error),
            SampleFormat::I32 => build_input::<i32>(&device, &config, &queue, &error),
            SampleFormat::I8 => build_input::<i8>(&device, &config, &queue, &error),
            SampleFormat::U8 => build_input::<u8>(&device, &config, &queue, &error),
            SampleFormat::F64 => build_input::<f64>(&device, &config, &queue, &error),
            other => return Err(format!("Unsupported microphone sample format {other}")),
        }
        .map_err(|e| format!("Could not open microphone \"{device_name}\": {e}"))?;
        stream
            .play()
            .map_err(|e| format!("Could not start microphone \"{device_name}\": {e}"))?;
        Ok(Self {
            _stream: stream,
            sample_rate,
            device_name,
            queue,
            error,
        })
    }
}

fn build_input<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    queue: &Queue,
    error: &ErrorSlot,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let q = queue.clone();
    device.build_input_stream(
        *config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            q.push(data.chunks(channels).map(|frame| {
                frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32
            }));
        },
        error_callback(error),
        None,
    )
}

impl InputSource for MicInput {
    fn drain(&self) -> Vec<f32> {
        self.queue.drain()
    }
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn label(&self) -> String {
        format!("Microphone: {} @ {} Hz", self.device_name, self.sample_rate)
    }
    fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|e| e.clone())
    }
}

/// A synthetic singer on a background thread, for trying the app without a mic.
pub struct DemoInput {
    queue: Queue,
    sample_rate: u32,
    hz_bits: Arc<AtomicU32>,
    /// Requested swell length (f32 bits); `u32::MAX` means "no restart pending".
    restart_bits: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DemoInput {
    pub fn start(hz: f32) -> Self {
        let sample_rate = 48_000;
        let queue = Queue::new(sample_rate);
        let hz_bits = Arc::new(AtomicU32::new(hz.to_bits()));
        let stop = Arc::new(AtomicBool::new(false));
        let restart_bits = Arc::new(AtomicU32::new(u32::MAX));
        let (q, bits, flag, restart) = (
            queue.clone(),
            hz_bits.clone(),
            stop.clone(),
            restart_bits.clone(),
        );
        let thread = std::thread::Builder::new()
            .name("demo-voice".into())
            .spawn(move || {
                let mut voice = DemoVoice::new(sample_rate, hz);
                let start = Instant::now();
                let mut produced: u64 = 0;
                while !flag.load(Ordering::Relaxed) {
                    voice.set_hz(f32::from_bits(bits.load(Ordering::Relaxed)));
                    let r = restart.swap(u32::MAX, Ordering::Relaxed);
                    if r != u32::MAX {
                        voice.set_cycle(f32::from_bits(r), 2.0);
                        voice.restart();
                    }
                    let due = (start.elapsed().as_secs_f64() * sample_rate as f64) as u64;
                    let n = due.saturating_sub(produced) as usize;
                    q.push((0..n).map(|_| voice.next_sample()));
                    produced += n as u64;
                    std::thread::sleep(Duration::from_millis(10));
                }
            })
            .ok();
        Self {
            queue,
            sample_rate,
            hz_bits,
            restart_bits,
            stop,
            thread,
        }
    }
}

impl Drop for DemoInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl InputSource for DemoInput {
    fn drain(&self) -> Vec<f32> {
        self.queue.drain()
    }
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn label(&self) -> String {
        "Demo input: synthetic voice (no microphone)".to_owned()
    }
    fn set_demo_hz(&self, hz: f32) {
        self.hz_bits.store(hz.to_bits(), Ordering::Relaxed);
    }
    fn restart_demo(&self, swell_secs: f32) {
        self.restart_bits
            .store(swell_secs.to_bits(), Ordering::Relaxed);
    }
    fn is_demo(&self) -> bool {
        true
    }
}

struct ToneShared {
    hz_bits: AtomicU32,
    amp_bits: AtomicU32,
    on: AtomicBool,
}

/// Reference-tone player: a sine on the default output device.
pub struct ToneOutput {
    _stream: cpal::Stream,
    shared: Arc<ToneShared>,
    device_name: String,
    error: ErrorSlot,
}

impl ToneOutput {
    pub fn open() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or_else(|| {
            "No speakers or headphones found (no default output device).".to_owned()
        })?;
        let device_name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| "default output".to_owned());
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Output \"{device_name}\" is not usable: {e}"))?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let shared = Arc::new(ToneShared {
            hz_bits: AtomicU32::new(220f32.to_bits()),
            amp_bits: AtomicU32::new(0.2f32.to_bits()),
            on: AtomicBool::new(false),
        });
        let error: ErrorSlot = Arc::default();
        let stream = match format {
            SampleFormat::F32 => build_output::<f32>(&device, &config, &shared, &error),
            SampleFormat::I16 => build_output::<i16>(&device, &config, &shared, &error),
            SampleFormat::U16 => build_output::<u16>(&device, &config, &shared, &error),
            SampleFormat::I32 => build_output::<i32>(&device, &config, &shared, &error),
            SampleFormat::I8 => build_output::<i8>(&device, &config, &shared, &error),
            SampleFormat::U8 => build_output::<u8>(&device, &config, &shared, &error),
            SampleFormat::F64 => build_output::<f64>(&device, &config, &shared, &error),
            other => return Err(format!("Unsupported output sample format {other}")),
        }
        .map_err(|e| format!("Could not open output \"{device_name}\": {e}"))?;
        stream
            .play()
            .map_err(|e| format!("Could not start output \"{device_name}\": {e}"))?;
        Ok(Self {
            _stream: stream,
            shared,
            device_name,
            error,
        })
    }

    pub fn set_hz(&self, hz: f32) {
        self.shared.hz_bits.store(hz.to_bits(), Ordering::Relaxed);
    }

    /// Linear amplitude, 0.0–1.0.
    pub fn set_volume(&self, amp: f32) {
        self.shared
            .amp_bits
            .store(amp.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_playing(&self, on: bool) {
        self.shared.on.store(on, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.shared.on.load(Ordering::Relaxed)
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|e| e.clone())
    }
}

fn build_output<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    shared: &Arc<ToneShared>,
    error: &ErrorSlot,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let mut osc = SineOsc::new(config.sample_rate);
    let sh = shared.clone();
    device.build_output_stream(
        *config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let hz = f32::from_bits(sh.hz_bits.load(Ordering::Relaxed));
            let amp = f32::from_bits(sh.amp_bits.load(Ordering::Relaxed));
            let on = sh.on.load(Ordering::Relaxed);
            for frame in data.chunks_mut(channels) {
                let v = T::from_sample(osc.next_sample(hz, amp, on));
                frame.fill(v);
            }
        },
        error_callback(error),
        None,
    )
}
