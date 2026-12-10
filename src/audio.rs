//! Audio I/O with cpal: microphone capture, a synthetic demo input, and the
//! reference-tone output stream.
//!
//! Design rules, because audio code runs on threads the UI doesn't control:
//!
//! * Streams are **opened on a dedicated thread** (which also owns them for
//!   their whole life), so a slow or hung audio backend can't freeze the window,
//!   and `!Send` stream types are never moved between threads.
//! * Audio callbacks are **lock-free and allocation-free**: samples go through
//!   a [`Ring`], parameters through atomics.
//! * Nothing here panics on device trouble. Every failure becomes a `String`
//!   message that the UI shows, and a backend panic during open is caught.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig};

use crate::ring::Ring;
use crate::synth::{DemoMode, DemoVoice, SineOsc};

/// Seconds of unread input the queue can hold before the oldest is dropped.
const MAX_QUEUED_SECS: usize = 3;
/// Sample rates outside this range are treated as a broken device.
pub const SAMPLE_RATE_LIMITS: std::ops::RangeInclusive<u32> = 8_000..=768_000;

/// A source of mono `f32` samples for the pitch tracker.
pub trait InputSource {
    /// Append all samples captured since the last call to `out`.
    fn drain_into(&self, out: &mut Vec<f32>);
    /// Sample rate of the samples, in Hz.
    fn sample_rate(&self) -> u32;
    /// Human-readable description shown in the status bar.
    fn label(&self) -> String;
    /// A fatal runtime error reported by the stream, if any.
    fn error(&self) -> Option<String> {
        None
    }
    /// How long since the device last delivered audio (`None` if never or n/a).
    fn silence_age(&self) -> Option<Duration> {
        None
    }
    /// Samples lost because the app didn't read fast enough.
    fn dropped_samples(&self) -> u64 {
        0
    }
    /// Retune a synthetic source (no-op for a real microphone).
    fn set_demo_hz(&self, _hz: f32) {}
    /// Restart a synthetic source's swell so it lines up with an attempt (no-op for a mic).
    fn restart_demo(&self, _swell_secs: f32) {}
    /// Choose what a synthetic source does and whether it is sounding right now (no-op for a mic).
    fn demo_control(&self, _mode: DemoMode, _gate: bool) {}
    /// Whether this is the synthetic demo voice rather than a real device.
    fn is_demo(&self) -> bool {
        false
    }
}

// ---- stream thread plumbing -----------------------------------------------------

/// Stops and releases a stream thread when dropped (without blocking).
struct StreamGuard {
    stop: Arc<AtomicBool>,
    thread: Thread,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

/// Run `build` on a new thread, hand its result back through a channel, and keep
/// the stream alive on that thread until the returned guard is dropped.
fn spawn_stream<I, F>(
    name: &str,
    build: F,
) -> Result<(Receiver<Result<I, String>>, StreamGuard), String>
where
    I: Send + 'static,
    F: FnOnce() -> Result<(cpal::Stream, I), String> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let handle: JoinHandle<()> = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let built = catch_unwind(AssertUnwindSafe(build)).unwrap_or_else(|_| {
                Err("the audio system crashed while opening the device".into())
            });
            match built {
                Ok((stream, info)) => {
                    let _ = tx.send(Ok(info));
                    while !flag.load(Ordering::Acquire) {
                        std::thread::park_timeout(Duration::from_millis(250));
                    }
                    drop(stream);
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        })
        .map_err(|e| format!("could not start the audio thread: {e}"))?;
    Ok((
        rx,
        StreamGuard {
            stop,
            thread: handle.thread().clone(),
        },
    ))
}

fn poll_channel<I>(rx: &Receiver<Result<I, String>>) -> Option<Result<I, String>> {
    match rx.try_recv() {
        Ok(r) => Some(r),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err("the audio thread ended unexpectedly".into())),
    }
}

/// Shared slot for a stream's fatal error message.
type ErrorSlot = Arc<Mutex<Option<String>>>;

/// Error callback: records genuine failures, ignores benign glitches.
fn error_callback(
    slot: &ErrorSlot,
    xruns: &Arc<AtomicU64>,
) -> impl FnMut(cpal::Error) + Send + 'static {
    let (slot, xruns) = (slot.clone(), xruns.clone());
    move |e: cpal::Error| match e.kind() {
        ErrorKind::Xrun => {
            xruns.fetch_add(1, Ordering::Relaxed);
        }
        ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {}
        _ => {
            if let Ok(mut s) = slot.lock() {
                *s = Some(e.to_string());
            }
        }
    }
}

fn read_error(slot: &ErrorSlot) -> Option<String> {
    slot.lock().ok().and_then(|e| e.clone())
}

fn device_name(d: &cpal::Device) -> String {
    d.description()
        .map(|d| d.name().to_owned())
        .unwrap_or_else(|_| "unnamed device".to_owned())
}

/// Names of the input devices the default audio host can see.
pub fn list_input_devices() -> Vec<String> {
    catch_unwind(|| {
        cpal::default_host()
            .input_devices()
            .map(|it| it.map(|d| device_name(&d)).collect())
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

/// Names of the output devices the default audio host can see.
pub fn list_output_devices() -> Vec<String> {
    catch_unwind(|| {
        cpal::default_host()
            .output_devices()
            .map(|it| it.map(|d| device_name(&d)).collect())
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

fn pick_input(wanted: Option<&str>) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    match wanted {
        None => host
            .default_input_device()
            .ok_or_else(|| "No microphone found (no default input device).".to_owned()),
        Some(name) => host
            .input_devices()
            .map_err(|e| format!("Could not list microphones: {e}"))?
            .find(|d| device_name(d) == name)
            .ok_or_else(|| format!("Microphone \"{name}\" is not available (unplugged?).")),
    }
}

fn pick_output(wanted: Option<&str>) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    match wanted {
        None => host.default_output_device().ok_or_else(|| {
            "No speakers or headphones found (no default output device).".to_owned()
        }),
        Some(name) => host
            .output_devices()
            .map_err(|e| format!("Could not list outputs: {e}"))?
            .find(|d| device_name(d) == name)
            .ok_or_else(|| format!("Output \"{name}\" is not available (unplugged?).")),
    }
}

// ---- microphone -----------------------------------------------------------------

struct MicShared {
    ring: Ring,
    error: ErrorSlot,
    xruns: Arc<AtomicU64>,
    /// Milliseconds since `born` at which the last buffer arrived (`u64::MAX` = never).
    last_data_ms: AtomicU64,
    born: Instant,
}

struct MicInfo {
    sample_rate: u32,
    device_name: String,
}

/// A microphone that is still being opened on its audio thread.
pub struct PendingMic {
    rx: Receiver<Result<MicInfo, String>>,
    guard: Option<StreamGuard>,
    shared: Arc<MicShared>,
}

/// Live microphone capture (downmixed to mono).
pub struct MicInput {
    _guard: StreamGuard,
    shared: Arc<MicShared>,
    sample_rate: u32,
    device_name: String,
}

impl PendingMic {
    /// Start opening `device` (the system default when `None`) without blocking.
    pub fn start(device: Option<String>) -> Result<Self, String> {
        let shared = Arc::new(MicShared {
            // Sized for up to 192 kHz; faster devices simply keep a little less history.
            ring: Ring::new(192_000 * MAX_QUEUED_SECS),
            error: Arc::default(),
            xruns: Arc::default(),
            last_data_ms: AtomicU64::new(u64::MAX),
            born: Instant::now(),
        });
        let sh = shared.clone();
        let (rx, guard) =
            spawn_stream("vocal-forge-mic", move || open_mic(device.as_deref(), &sh))?;
        Ok(Self {
            rx,
            guard: Some(guard),
            shared,
        })
    }

    /// `None` while still opening; then the finished microphone or the reason it failed.
    pub fn poll(&mut self) -> Option<Result<MicInput, String>> {
        let result = poll_channel(&self.rx)?;
        let guard = self.guard.take()?;
        Some(result.map(|info| MicInput {
            _guard: guard,
            shared: self.shared.clone(),
            sample_rate: info.sample_rate,
            device_name: info.device_name,
        }))
    }
}

fn open_mic(
    wanted: Option<&str>,
    shared: &Arc<MicShared>,
) -> Result<(cpal::Stream, MicInfo), String> {
    let device = pick_input(wanted)?;
    let name = device_name(&device);
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Microphone \"{name}\" is not usable: {e}"))?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    if !SAMPLE_RATE_LIMITS.contains(&config.sample_rate) {
        return Err(format!(
            "Microphone \"{name}\" reports an unusable sample rate ({} Hz).",
            config.sample_rate
        ));
    }
    let stream = match format {
        SampleFormat::F32 => build_input::<f32>(&device, &config, shared),
        SampleFormat::I16 => build_input::<i16>(&device, &config, shared),
        SampleFormat::U16 => build_input::<u16>(&device, &config, shared),
        SampleFormat::I32 => build_input::<i32>(&device, &config, shared),
        SampleFormat::I8 => build_input::<i8>(&device, &config, shared),
        SampleFormat::U8 => build_input::<u8>(&device, &config, shared),
        SampleFormat::F64 => build_input::<f64>(&device, &config, shared),
        other => {
            return Err(format!(
                "Microphone \"{name}\" uses an unsupported sample format ({other})."
            ));
        }
    }
    .map_err(|e| format!("Could not open microphone \"{name}\": {e}"))?;
    stream
        .play()
        .map_err(|e| format!("Could not start microphone \"{name}\": {e}"))?;
    Ok((
        stream,
        MicInfo {
            sample_rate: config.sample_rate,
            device_name: name,
        },
    ))
}

fn build_input<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    shared: &Arc<MicShared>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let sh = shared.clone();
    device.build_input_stream(
        *config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            // Average each frame's channels; a ragged final chunk averages what it has.
            sh.ring.push(data.chunks(channels).map(|frame| {
                frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / frame.len() as f32
            }));
            sh.last_data_ms
                .store(sh.born.elapsed().as_millis() as u64, Ordering::Relaxed);
        },
        error_callback(&shared.error, &shared.xruns),
        None,
    )
}

impl InputSource for MicInput {
    fn drain_into(&self, out: &mut Vec<f32>) {
        self.shared.ring.drain_into(out);
    }
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn label(&self) -> String {
        format!("Microphone: {} @ {} Hz", self.device_name, self.sample_rate)
    }
    fn error(&self) -> Option<String> {
        read_error(&self.shared.error)
    }
    fn silence_age(&self) -> Option<Duration> {
        let last = self.shared.last_data_ms.load(Ordering::Relaxed);
        let now = self.shared.born.elapsed().as_millis() as u64;
        // Before the first buffer, measure from creation so a dead device is noticed.
        Some(Duration::from_millis(
            now.saturating_sub(if last == u64::MAX { 0 } else { last }),
        ))
    }
    fn dropped_samples(&self) -> u64 {
        self.shared.ring.overruns()
    }
}

// ---- demo input -----------------------------------------------------------------

/// A synthetic singer on a background thread, for trying the app without a mic.
pub struct DemoInput {
    ring: Arc<Ring>,
    sample_rate: u32,
    hz_bits: Arc<AtomicU32>,
    /// Requested swell length (f32 bits); `u32::MAX` means "no restart pending".
    restart_bits: Arc<AtomicU32>,
    /// [`DemoMode`] (low bits) and the gate flag (bit 8), packed for one atomic.
    control: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DemoInput {
    /// Start generating a voice at `hz`.
    pub fn start(hz: f32) -> Self {
        let sample_rate = 48_000;
        let ring = Arc::new(Ring::new(sample_rate as usize * MAX_QUEUED_SECS));
        let hz_bits = Arc::new(AtomicU32::new(hz.to_bits()));
        let restart_bits = Arc::new(AtomicU32::new(u32::MAX));
        let stop = Arc::new(AtomicBool::new(false));
        let control = Arc::new(AtomicU32::new(DemoMode::Swell.to_u32() | 0x100));
        let (q, bits, flag, restart, ctl) = (
            ring.clone(),
            hz_bits.clone(),
            stop.clone(),
            restart_bits.clone(),
            control.clone(),
        );
        let thread = std::thread::Builder::new()
            .name("demo-voice".into())
            .spawn(move || {
                let mut voice = DemoVoice::new(sample_rate, hz);
                let start = Instant::now();
                let mut produced: u64 = 0;
                while !flag.load(Ordering::Relaxed) {
                    voice.set_hz(f32::from_bits(bits.load(Ordering::Relaxed)));
                    let c = ctl.load(Ordering::Relaxed);
                    voice.set_mode(DemoMode::from_u32(c & 0xFF), c & 0x100 != 0);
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
            ring,
            sample_rate,
            hz_bits,
            restart_bits,
            control,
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
    fn drain_into(&self, out: &mut Vec<f32>) {
        self.ring.drain_into(out);
    }
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn label(&self) -> String {
        "Demo input: synthetic voice (no microphone)".to_owned()
    }
    fn dropped_samples(&self) -> u64 {
        self.ring.overruns()
    }
    fn set_demo_hz(&self, hz: f32) {
        self.hz_bits.store(hz.to_bits(), Ordering::Relaxed);
    }
    fn restart_demo(&self, swell_secs: f32) {
        self.restart_bits
            .store(swell_secs.to_bits(), Ordering::Relaxed);
    }
    fn demo_control(&self, mode: DemoMode, gate: bool) {
        self.control.store(
            mode.to_u32() | if gate { 0x100 } else { 0 },
            Ordering::Relaxed,
        );
    }
    fn is_demo(&self) -> bool {
        true
    }
}

// ---- reference tone output --------------------------------------------------------

struct ToneShared {
    hz_bits: AtomicU32,
    amp_bits: AtomicU32,
    on: AtomicBool,
    error: ErrorSlot,
    xruns: Arc<AtomicU64>,
}

/// A tone output that is still being opened on its audio thread.
pub struct PendingTone {
    rx: Receiver<Result<String, String>>,
    guard: Option<StreamGuard>,
    shared: Arc<ToneShared>,
}

/// Reference-tone player: a sine on an output device.
pub struct ToneOutput {
    _guard: StreamGuard,
    shared: Arc<ToneShared>,
    device_name: String,
}

impl PendingTone {
    /// Start opening `device` (the system default when `None`) without blocking.
    pub fn start(device: Option<String>) -> Result<Self, String> {
        let shared = Arc::new(ToneShared {
            hz_bits: AtomicU32::new(220f32.to_bits()),
            amp_bits: AtomicU32::new(0.2f32.to_bits()),
            on: AtomicBool::new(false),
            error: Arc::default(),
            xruns: Arc::default(),
        });
        let sh = shared.clone();
        let (rx, guard) = spawn_stream("vocal-forge-tone", move || {
            open_tone(device.as_deref(), &sh)
        })?;
        Ok(Self {
            rx,
            guard: Some(guard),
            shared,
        })
    }

    /// `None` while still opening; then the finished output or the reason it failed.
    pub fn poll(&mut self) -> Option<Result<ToneOutput, String>> {
        let result = poll_channel(&self.rx)?;
        let guard = self.guard.take()?;
        Some(result.map(|device_name| ToneOutput {
            _guard: guard,
            shared: self.shared.clone(),
            device_name,
        }))
    }

    /// Set the pitch that will play once the output is open.
    pub fn preset(&self, hz: f32, volume: f32, on: bool) {
        self.shared.hz_bits.store(hz.to_bits(), Ordering::Relaxed);
        self.shared
            .amp_bits
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.shared.on.store(on, Ordering::Relaxed);
    }
}

fn open_tone(
    wanted: Option<&str>,
    shared: &Arc<ToneShared>,
) -> Result<(cpal::Stream, String), String> {
    let device = pick_output(wanted)?;
    let name = device_name(&device);
    let supported = device
        .default_output_config()
        .map_err(|e| format!("Output \"{name}\" is not usable: {e}"))?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    if !SAMPLE_RATE_LIMITS.contains(&config.sample_rate) {
        return Err(format!(
            "Output \"{name}\" reports an unusable sample rate ({} Hz).",
            config.sample_rate
        ));
    }
    let stream = match format {
        SampleFormat::F32 => build_output::<f32>(&device, &config, shared),
        SampleFormat::I16 => build_output::<i16>(&device, &config, shared),
        SampleFormat::U16 => build_output::<u16>(&device, &config, shared),
        SampleFormat::I32 => build_output::<i32>(&device, &config, shared),
        SampleFormat::I8 => build_output::<i8>(&device, &config, shared),
        SampleFormat::U8 => build_output::<u8>(&device, &config, shared),
        SampleFormat::F64 => build_output::<f64>(&device, &config, shared),
        other => {
            return Err(format!(
                "Output \"{name}\" uses an unsupported sample format ({other})."
            ));
        }
    }
    .map_err(|e| format!("Could not open output \"{name}\": {e}"))?;
    stream
        .play()
        .map_err(|e| format!("Could not start output \"{name}\": {e}"))?;
    Ok((stream, name))
}

fn build_output<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    shared: &Arc<ToneShared>,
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
                frame.fill(T::from_sample(osc.next_sample(hz, amp, on)));
            }
        },
        error_callback(&shared.error, &shared.xruns),
        None,
    )
}

impl ToneOutput {
    /// Set the tone's frequency.
    pub fn set_hz(&self, hz: f32) {
        if hz.is_finite() && hz > 0.0 {
            self.shared.hz_bits.store(hz.to_bits(), Ordering::Relaxed);
        }
    }

    /// Linear amplitude, 0.0–1.0.
    pub fn set_volume(&self, amp: f32) {
        self.shared
            .amp_bits
            .store(amp.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// Fade the tone in or out.
    pub fn set_playing(&self, on: bool) {
        self.shared.on.store(on, Ordering::Relaxed);
    }

    /// Whether the tone is switched on.
    pub fn is_playing(&self) -> bool {
        self.shared.on.load(Ordering::Relaxed)
    }

    /// Name of the output device.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// A fatal runtime error reported by the stream, if any.
    pub fn error(&self) -> Option<String> {
        read_error(&self.shared.error)
    }
}
