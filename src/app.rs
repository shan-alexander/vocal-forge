//! The egui application: state, audio plumbing and the exercise state machines.
//! Screens are drawn in `views` (home, profiles, history, settings) and
//! `ui_exercises` (one screen per exercise).

use std::collections::HashMap;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};
use serde_json::json;

use crate::analysis::{CrescendoResult, Frame, RangeTracker, Tracker, analyze_crescendo};
use crate::audio::{
    DemoInput, InputSource, PendingMic, PendingTone, ToneOutput, list_input_devices,
    list_output_devices,
};
use crate::db::{Db, ExerciseResult, NewResult, Streaks, User, UserStats};
use crate::exercises::{ExerciseKind, default_target_midi, pick_match_targets};
use crate::notes::{hz_to_midi, midi_name, midi_to_hz};
use crate::scoring::{
    BreathingPlan, BreathingResult, CONTOURS, DEFAULT_GATE_DB, HumResult, MatchResult, MatchStatus,
    MatchTracker, NoiseCalibration, RoundOutcome, TrillResult, analyze_breathing, analyze_hum,
    analyze_match, analyze_trill, calibrate_noise,
};
use crate::synth::DemoMode;
use crate::theme::{self, Fx};

/// Seconds of pitch history kept for the scrolling scope.
pub(crate) const TRACE_SECS: f32 = 10.0;
/// Lowest / highest target notes offered (C2..C6).
pub(crate) const TARGET_RANGE: std::ops::RangeInclusive<i32> = 36..=84;
/// "Get ready" time before a timed attempt starts.
pub(crate) const COUNT_IN_SECS: f32 = 2.5;
/// How long the room is measured during calibration.
pub(crate) const CALIB_SECS: f32 = 3.0;
/// Rounds in a pitch-matching game.
pub(crate) const MATCH_ROUNDS: usize = 5;
/// Cents either side of the target that count as "on the note" in the matching game.
pub(crate) const MATCH_TOLERANCE_CENTS: f32 = 35.0;
/// How long the note must be held to lock on, seconds.
pub(crate) const MATCH_HOLD_SECS: f32 = 0.5;
/// Seconds the reference note plays at the start of a round.
pub(crate) const MATCH_LISTEN_SECS: f32 = 1.6;
/// Seconds the reference note plays when the singer asks to hear it again.
pub(crate) const MATCH_REPLAY_SECS: f32 = 1.2;
/// Quiet time after the reference note before the microphone counts as the singer,
/// so its fade-out and the speaker's delay aren't scored.
pub(crate) const MATCH_TONE_TAIL_SECS: f32 = 0.1;
/// Seconds a round waits for a hit before counting it a miss.
pub(crate) const MATCH_SING_SECS: f32 = 9.0;
/// Pause after a round (to show the result) before the next.
pub(crate) const MATCH_PAUSE_SECS: f32 = 1.2;

/// Where the user is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    /// "Who's practising?"
    Welcome,
    Home,
    Exercise(ExerciseKind),
    /// Low and high range training.
    Range,
    Profiles,
    History,
    Settings,
}

/// Lifecycle of a timed attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Phase {
    #[default]
    Idle,
    /// Counting down ("get ready").
    CountIn,
    Running,
    /// Finished; a result is on screen.
    Done,
}

/// Bookkeeping shared by every timed attempt.
#[derive(Debug, Clone, Default)]
pub(crate) struct Attempt {
    pub phase: Phase,
    /// Audio-clock time the timed part began (`t_begin` + count-in).
    pub t_start: f32,
    /// `Some(id)` once the current result is in the database.
    pub saved_id: Option<i64>,
    pub message: Option<String>,
}

impl Attempt {
    /// Start counting in at `now`.
    pub fn begin(&mut self, now: f32, count_in: f32) {
        *self = Attempt {
            phase: Phase::CountIn,
            t_start: now + count_in,
            ..Default::default()
        };
    }

    /// Whether the attempt is counting in or running.
    pub fn active(&self) -> bool {
        matches!(self.phase, Phase::CountIn | Phase::Running)
    }

    /// Move from count-in to running when the time comes. Returns `true` exactly
    /// when the attempt has just started running.
    pub fn advance(&mut self, now: f32) -> bool {
        if self.phase == Phase::CountIn && now >= self.t_start {
            self.phase = Phase::Running;
            return true;
        }
        false
    }

    /// Seconds into the timed part (negative during the count-in).
    pub fn elapsed(&self, now: f32) -> f32 {
        now - self.t_start
    }
}

/// Sustained-vowel crescendo.
pub(crate) struct CrescendoState {
    pub att: Attempt,
    pub target_midi: i32,
    pub secs: f32,
    pub frames: Vec<Frame>,
    pub result: Option<CrescendoResult>,
}

/// Humming.
pub(crate) struct HumState {
    pub att: Attempt,
    pub target_midi: i32,
    pub secs: f32,
    pub frames: Vec<Frame>,
    pub result: Option<HumResult>,
    /// Smoothed live resonance estimate (0–100).
    pub live_resonance: Option<f32>,
}

/// Lip trill / siren.
pub(crate) struct TrillState {
    pub att: Attempt,
    pub contour: usize,
    pub start_midi: i32,
    /// Frames with `t` relative to the glide's start.
    pub frames: Vec<Frame>,
    pub result: Option<TrillResult>,
}

/// Breathing.
pub(crate) struct BreathState {
    pub att: Attempt,
    pub plan: BreathingPlan,
    /// Frames of each cycle's exhale.
    pub exhales: Vec<Vec<Frame>>,
    pub result: Option<BreathingResult>,
}

/// Pitch range.
pub(crate) struct RangeState {
    pub att: Attempt,
    pub tracker: RangeTracker,
}

/// Where a pitch-matching round is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MatchStep {
    /// The reference note is playing.
    Listen,
    /// Sing it!
    Sing,
    /// Round over (`hit`), brief pause.
    Pause { hit: bool },
}

/// Pitch-matching game.
pub(crate) struct MatchState {
    pub att: Attempt,
    pub targets: Vec<i32>,
    pub round: usize,
    pub step: MatchStep,
    pub step_t: f32,
    pub tracker: Option<MatchTracker>,
    /// Audio clock until which a replayed reference note masks the microphone.
    pub replay_until: f32,
    pub status: MatchStatus,
    pub outcomes: Vec<RoundOutcome>,
    pub result: Option<MatchResult>,
    pub rounds: usize,
    pub seed: u32,
}

/// Microphone calibration.
pub(crate) struct CalibState {
    pub att: Attempt,
    pub frames: Vec<Frame>,
    pub result: Option<NoiseCalibration>,
    pub message: Option<String>,
}

/// Fields of the profile editor.
#[derive(Default)]
pub(crate) struct ProfileForm {
    /// `None` = creating a new profile.
    pub editing: Option<i64>,
    pub name: String,
    pub voice_type: Option<String>,
    pub notes: String,
    pub error: Option<String>,
}

/// Cached numbers for the home screen.
#[derive(Debug, Clone, Default)]
pub(crate) struct HomeData {
    pub streaks: Streaks,
    pub week: Vec<u32>,
    pub weekday: u32,
    pub hour: u32,
    pub done_today: Vec<String>,
    pub best: HashMap<String, f64>,
    pub spark: HashMap<String, Vec<f64>>,
    pub range: (Option<f64>, Option<f64>),
    /// Local day the numbers were loaded for; changing it invalidates the cache.
    loaded_day: Option<i64>,
}

/// The Vocal Forge application: owns the database handle, the audio devices and every exercise's state, and draws the UI.
pub struct VocalForgeApp {
    pub(crate) db: Option<Db>,
    pub(crate) db_location: String,
    pub(crate) db_error: Option<String>,
    pub(crate) users: Vec<User>,
    pub(crate) current_user: Option<i64>,
    pub(crate) session_id: Option<i64>,

    pub(crate) screen: Screen,

    pub(crate) input: Option<Box<dyn InputSource>>,
    pub(crate) input_pending: Option<PendingMic>,
    pub(crate) input_message: Option<String>,
    pub(crate) scratch: Vec<f32>,
    /// Dropped input samples already accounted for by the audio clock.
    input_dropped: u64,
    pub(crate) stall_notice: bool,
    pub(crate) tracker: Option<Tracker>,
    pub(crate) trace: Vec<Frame>,
    pub(crate) latest: Option<Frame>,
    /// Loudness gate in use by the tracker.
    pub(crate) applied_gate: f32,
    /// Gate for singers without a saved calibration (set by a session-only calibration).
    pub(crate) session_gate: Option<f32>,

    pub(crate) input_device: Option<String>,
    pub(crate) output_device: Option<String>,
    pub(crate) input_devices: Vec<String>,
    pub(crate) output_devices: Vec<String>,

    pub(crate) tone: Option<ToneOutput>,
    pub(crate) tone_pending: Option<PendingTone>,
    pub(crate) tone_message: Option<String>,
    pub(crate) tone_volume: f32,
    pub(crate) tone_hz: f32,
    /// Audio-clock time at which a timed reference tone should stop.
    pub(crate) tone_until: Option<f32>,

    pub(crate) crescendo: CrescendoState,
    pub(crate) hum: HumState,
    pub(crate) trill: TrillState,
    pub(crate) breath: BreathState,
    pub(crate) range: RangeState,
    pub(crate) matching: MatchState,
    pub(crate) calib: CalibState,
    pub(crate) range_training: crate::ui_range::RangeTraining,

    pub(crate) form: ProfileForm,
    pub(crate) confirm_delete: Option<i64>,
    pub(crate) history: Option<(i64, UserStats, Vec<ExerciseResult>)>,
    pub(crate) home: Option<(i64, HomeData)>,
    pub(crate) status: Option<String>,
    pub(crate) fx: Fx,
    pub(crate) last_frame_time: f64,
    pub(crate) tour: Option<crate::tour::Tour>,
}

fn new_crescendo(target_midi: i32) -> CrescendoState {
    CrescendoState {
        att: Attempt::default(),
        target_midi,
        secs: 8.0,
        frames: Vec::new(),
        result: None,
    }
}

fn new_hum(target_midi: i32) -> HumState {
    HumState {
        att: Attempt::default(),
        target_midi,
        secs: 10.0,
        frames: Vec::new(),
        result: None,
        live_resonance: None,
    }
}

fn new_trill(start_midi: i32) -> TrillState {
    TrillState {
        att: Attempt::default(),
        contour: 0,
        start_midi,
        frames: Vec::new(),
        result: None,
    }
}

fn new_breath(plan: BreathingPlan) -> BreathState {
    BreathState {
        att: Attempt::default(),
        plan,
        exhales: Vec::new(),
        result: None,
    }
}

fn new_range() -> RangeState {
    RangeState {
        att: Attempt::default(),
        tracker: RangeTracker::default(),
    }
}

fn new_match(rounds: usize, seed: u32) -> MatchState {
    MatchState {
        att: Attempt::default(),
        targets: Vec::new(),
        round: 0,
        step: MatchStep::Listen,
        step_t: 0.0,
        tracker: None,
        replay_until: f32::NEG_INFINITY,
        status: MatchStatus::Searching,
        outcomes: Vec::new(),
        result: None,
        rounds,
        seed,
    }
}

fn new_calib() -> CalibState {
    CalibState {
        att: Attempt::default(),
        frames: Vec::new(),
        result: None,
        message: None,
    }
}

/// `text`, cut to at most `max` characters with an ellipsis for the rest.
fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_owned(),
        Some(_) => {
            let kept: String = text.chars().take(max.saturating_sub(1)).collect();
            format!("{}…", kept.trim_end())
        }
    }
}

/// "Good morning" / "Good afternoon" / "Good evening" for a local hour (0–23).
pub(crate) fn greeting(hour: u32) -> &'static str {
    match hour {
        0..=4 => "Still up",
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    }
}

/// Short weekday labels for the last `n` days ending today; `weekday` is today's index (0 = Monday).
pub(crate) fn day_labels(weekday: u32, n: usize) -> Vec<&'static str> {
    const NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    (0..n)
        .map(|i| {
            let back = (n - 1 - i) as u32;
            NAMES[((weekday % 7) + 7 - back % 7) as usize % 7]
        })
        .collect()
}

impl VocalForgeApp {
    /// A new app: opens the database and starts opening the microphone.
    pub fn new() -> Self {
        let (db, db_location, db_error) = open_db();
        let mut app = Self::with_db(db, db_location, db_error);
        app.load_settings();
        app.open_mic();
        app
    }

    /// An app with no audio devices attached (tests, tours): everything is driven by
    /// feeding frames in.
    pub(crate) fn with_db(db: Option<Db>, db_location: String, db_error: Option<String>) -> Self {
        let default_target = default_target_midi(None);
        let mut app = Self {
            db,
            db_location,
            db_error,
            users: Vec::new(),
            current_user: None,
            session_id: None,
            screen: Screen::Home,
            input: None,
            input_pending: None,
            input_message: None,
            scratch: Vec::new(),
            input_dropped: 0,
            stall_notice: false,
            tracker: None,
            trace: Vec::new(),
            latest: None,
            applied_gate: DEFAULT_GATE_DB,
            session_gate: None,
            input_device: None,
            output_device: None,
            input_devices: Vec::new(),
            output_devices: Vec::new(),
            tone: None,
            tone_pending: None,
            tone_message: None,
            tone_volume: 0.25,
            tone_hz: midi_to_hz(default_target as f32),
            tone_until: None,
            crescendo: new_crescendo(default_target),
            hum: new_hum(default_target),
            trill: new_trill(default_target - 3),
            breath: new_breath(BreathingPlan::default()),
            range: new_range(),
            matching: new_match(MATCH_ROUNDS, 1),
            calib: new_calib(),
            range_training: Default::default(),
            form: ProfileForm::default(),
            confirm_delete: None,
            history: None,
            home: None,
            status: None,
            fx: Fx::default(),
            last_frame_time: 0.0,
            tour: None,
        };
        app.reload_users();
        match app.users.len() {
            0 | 1 => {
                if let Some(u) = app.users.first() {
                    let id = u.id;
                    app.select_user(Some(id));
                } else {
                    app.screen = Screen::Welcome;
                }
            }
            _ => app.screen = Screen::Welcome,
        }
        app
    }

    fn load_settings(&mut self) {
        let Some(db) = &self.db else { return };
        self.input_device = db.get_setting("input_device").ok().flatten();
        self.output_device = db.get_setting("output_device").ok().flatten();
        if let Ok(Some(v)) = db.get_setting("tone_volume")
            && let Ok(v) = v.parse::<f32>()
        {
            self.tone_volume = v.clamp(0.0, 0.6);
        }
    }

    pub(crate) fn save_setting(&mut self, key: &str, value: Option<&str>) {
        if let Some(db) = &self.db
            && let Err(e) = db.set_setting(key, value)
        {
            self.status = Some(format!("Could not save a setting: {e:#}"));
        }
    }

    // ---- data ------------------------------------------------------------

    pub(crate) fn reload_users(&mut self) {
        if let Some(db) = &self.db {
            match db.list_users() {
                Ok(u) => self.users = u,
                Err(e) => self.status = Some(format!("Could not load profiles: {e:#}")),
            }
        }
    }

    pub(crate) fn user(&self) -> Option<&User> {
        self.current_user
            .and_then(|id| self.users.iter().find(|u| u.id == id))
    }

    fn end_session(&mut self) {
        if let (Some(db), Some(sid)) = (&self.db, self.session_id.take()) {
            let _ = db.end_session(sid);
            if let Some(uid) = self.current_user {
                let _ = db.prune_empty_sessions(uid);
            }
        }
    }

    /// Switch the active profile, closing the previous practice session.
    pub(crate) fn select_user(&mut self, id: Option<i64>) {
        if id == self.current_user && self.session_id.is_some() {
            return;
        }
        self.end_session();
        // A result on screen belongs to the previous singer; don't let it be saved or shown as theirs.
        self.cancel_attempts();
        self.current_user = id;
        self.history = None;
        self.home = None;
        if let (Some(db), Some(uid)) = (&self.db, id) {
            match db.start_session(uid) {
                Ok(s) => self.session_id = Some(s.id),
                Err(e) => self.status = Some(format!("Could not start a session: {e:#}")),
            }
        }
        let vt = self.user().and_then(|u| u.voice_type.clone());
        let base = default_target_midi(vt.as_deref());
        self.crescendo.target_midi = base;
        self.hum.target_midi = base;
        self.trill.start_midi = base - 3;
        self.apply_gate();
    }

    /// Persist one result for the current singer and refresh derived views.
    pub(crate) fn record(&mut self, result: NewResult) -> Result<i64, String> {
        let db = self.db.as_ref().ok_or("No database available.")?;
        let Some(uid) = self.current_user else {
            return Err("Pick or create a profile to save results.".into());
        };
        if self.session_id.is_none() {
            self.session_id = Some(db.start_session(uid).map_err(|e| format!("{e:#}"))?.id);
        }
        let sid = self.session_id.expect("set above");
        let r = db
            .record_result(sid, &result)
            .map_err(|e| format!("{e:#}"))?;
        self.history = None;
        self.home = None;
        Ok(r.id)
    }

    /// Record `result`, returning what to store on the attempt.
    fn store(&mut self, result: NewResult) -> (Option<i64>, Option<String>) {
        match self.record(result) {
            Ok(id) => (Some(id), None),
            Err(e) => (None, Some(e)),
        }
    }

    /// Home-screen numbers for the active singer: loaded on demand and cached
    /// until progress changes or the singer's local day or hour changes.
    pub(crate) fn home_data(&mut self) -> Option<HomeData> {
        let uid = self.current_user?;
        let Some(db) = self.db.as_ref() else {
            return self
                .home
                .as_ref()
                .filter(|(id, _)| *id == uid)
                .map(|(_, d)| d.clone());
        };
        let clock = db.local_datetime();
        if let Some((id, d)) = &self.home
            && *id == uid
        {
            match &clock {
                Ok(c) if d.loaded_day == Some(c.day) && d.hour == c.hour => {
                    return Some(d.clone());
                }
                Ok(_) => {}
                Err(e) => {
                    // Keep showing the last numbers; the next frame tries the clock again.
                    let message = format!("Clock query failed: {e:#}");
                    let cached = d.clone();
                    if self.status.as_deref() != Some(message.as_str()) {
                        self.status = Some(message);
                    }
                    return Some(cached);
                }
            }
        }
        let mut d = HomeData::default();
        match clock {
            Ok(c) => {
                d.loaded_day = Some(c.day);
                d.hour = c.hour;
                d.weekday = c.weekday;
            }
            Err(e) => self.status = Some(format!("Clock query failed: {e:#}")),
        }
        d.streaks = db.streaks(uid).unwrap_or_default();
        d.week = db.activity(uid, 7).unwrap_or_else(|_| vec![0; 7]);
        d.done_today = db.completed_today(uid).unwrap_or_default();
        d.best = db.best_scores(uid).unwrap_or_default();
        d.range = db.range_bounds(uid).unwrap_or((None, None));
        for k in ExerciseKind::ALL {
            let h = db.score_history(uid, k.id(), 12).unwrap_or_default();
            d.spark.insert(k.id().to_owned(), h);
        }
        self.home = Some((uid, d.clone()));
        Some(d)
    }

    // ---- audio -----------------------------------------------------------

    /// Begin opening the chosen microphone on its own thread (never blocks the UI).
    pub(crate) fn open_mic(&mut self) {
        self.input = None;
        self.input_message = None;
        self.stall_notice = false;
        self.input_pending = None;
        match PendingMic::start(self.input_device.clone()) {
            Ok(p) => self.input_pending = Some(p),
            Err(e) => self.input_message = Some(e),
        }
        self.reset_tracking();
    }

    pub(crate) fn use_demo_input(&mut self) {
        self.input_pending = None;
        self.input_message = None;
        self.input = Some(Box::new(DemoInput::start(midi_to_hz(
            self.hum.target_midi as f32,
        ))));
        self.reset_tracking();
    }

    fn reset_tracking(&mut self) {
        self.tracker = None;
        self.input_dropped = 0;
        self.trace.clear();
        self.latest = None;
        self.cancel_attempts();
    }

    pub(crate) fn is_demo(&self) -> bool {
        self.input.as_ref().is_some_and(|i| i.is_demo())
    }

    pub(crate) fn refresh_devices(&mut self) {
        self.input_devices = list_input_devices();
        self.output_devices = list_output_devices();
    }

    /// The loudness gate in effect: the singer's calibration, else a session one, else the default.
    pub(crate) fn gate_db(&self) -> f32 {
        self.user()
            .and_then(|u| u.gate_db)
            .map(|g| g as f32)
            .or(self.session_gate)
            .unwrap_or(DEFAULT_GATE_DB)
    }

    fn apply_gate(&mut self) {
        let g = self.gate_db();
        if let Some(t) = &mut self.tracker {
            t.set_gate_db(g);
        }
        self.applied_gate = g;
    }

    /// Finish any microphone / tone output that was opening in the background.
    fn poll_devices(&mut self) {
        if let Some(p) = &mut self.input_pending
            && let Some(result) = p.poll()
        {
            self.input_pending = None;
            match result {
                Ok(m) => self.input = Some(Box::new(m)),
                Err(e) => {
                    // A saved device that has gone away shouldn't leave the app mute.
                    if self.input_device.is_some() {
                        self.input_message = Some(format!(
                            "Saved microphone unavailable ({e}); using the system default."
                        ));
                        self.input_device = None;
                        if let Ok(p) = PendingMic::start(None) {
                            self.input_pending = Some(p);
                        }
                    } else {
                        self.input_message = Some(e);
                    }
                }
            }
        }
        if let Some(p) = &mut self.tone_pending
            && let Some(result) = p.poll()
        {
            self.tone_pending = None;
            match result {
                Ok(t) => {
                    t.set_hz(self.tone_hz);
                    t.set_volume(self.tone_volume);
                    self.tone = Some(t);
                    self.tone_message = None;
                }
                Err(e) => self.tone_message = Some(e),
            }
        }
        if let Some(t) = &self.tone
            && let Some(err) = t.error()
        {
            self.tone_message = Some(format!("Output stopped: {err}"));
            self.tone = None;
        }
    }

    /// Pull new audio, run the tracker, and route frames to the active exercise.
    pub(crate) fn pump_audio(&mut self) {
        self.poll_devices();
        if self.gate_db() != self.applied_gate {
            self.apply_gate();
        }
        let Some(input) = &self.input else { return };
        if let Some(err) = input.error() {
            self.input_message = Some(format!("Microphone stopped: {err}"));
        } else if !input.is_demo() {
            // A device that is open but delivers nothing (unplugged, muted by the OS).
            let stalled = input
                .silence_age()
                .is_some_and(|age| age > Duration::from_secs(2));
            if stalled && !self.stall_notice {
                self.stall_notice = true;
                self.input_message = Some(
                    "No audio is arriving from the microphone (unplugged or blocked?).".into(),
                );
            } else if !stalled && self.stall_notice {
                self.stall_notice = false;
                self.input_message = None;
            }
        }
        self.scratch.clear();
        input.drain_into(&mut self.scratch);
        let sr = input.sample_rate();
        let dropped = input.dropped_samples();
        let lost = dropped.saturating_sub(self.input_dropped);
        self.input_dropped = dropped;
        if self
            .tracker
            .as_ref()
            .is_none_or(|t| t.sample_rate() != sr.max(8_000))
        {
            let mut t = Tracker::new(sr);
            t.set_gate_db(self.applied_gate);
            self.tracker = Some(t);
        }
        let range_mode = self.screen == Screen::Range;
        if let Some(t) = &mut self.tracker {
            t.set_range_mode(range_mode);
        }
        let samples = std::mem::take(&mut self.scratch);
        let tracker = self.tracker.as_mut().expect("set above");
        tracker.skip_lost(lost);
        let frames = tracker.push(&samples);
        self.scratch = samples;
        // Timed attempts start and stop on the audio clock. Advance them after
        // each frame so a slow UI frame neither drops the beginning of an attempt
        // nor records audio from after its end. Transitions that start a new
        // reference tone (pitch match CountIn/Pause, range training Rest) still
        // wait for the final tick of the pump so the tone plays in real time.
        let last = frames.len().saturating_sub(1);
        for (i, f) in frames.into_iter().enumerate() {
            self.ingest(f);
            if i < last && self.tick_per_frame() {
                self.tick(f.t);
            }
        }
        if let Some(now) = self.latest.map(|f| f.t) {
            self.trim_trace(now);
            self.tick(now);
            self.drive_demo(now);
        }
    }

    /// Whether the current screen is inside an audio-clocked recording window
    /// that should advance after each frame rather than once per UI pump.
    fn tick_per_frame(&self) -> bool {
        match self.screen {
            Screen::Exercise(
                ExerciseKind::Crescendo
                | ExerciseKind::Humming
                | ExerciseKind::LipTrill
                | ExerciseKind::Breathing,
            )
            | Screen::Settings => true,
            Screen::Exercise(ExerciseKind::PitchMatch) => {
                self.matching.att.phase == Phase::Running
                    && matches!(self.matching.step, MatchStep::Listen | MatchStep::Sing)
            }
            Screen::Range => matches!(
                self.range_training.step,
                crate::ui_range::RangeStep::Cue | crate::ui_range::RangeStep::Sing
            ),
            _ => false,
        }
    }

    /// Accept one analysis frame: show it and hand it to the active exercise.
    pub(crate) fn ingest(&mut self, f: Frame) {
        self.trace.push(f);
        self.latest = Some(f);
        self.route_frame(f);
    }

    pub(crate) fn trim_trace(&mut self, now: f32) {
        let cut = self.trace.partition_point(|f| now - f.t > TRACE_SECS);
        if cut > 256 {
            self.trace.drain(..cut);
        }
    }

    // ---- navigation ------------------------------------------------------

    /// Navigate, abandoning any attempt in progress and silencing the tone, so
    /// nothing keeps recording (or saving) behind another screen.
    pub(crate) fn set_screen(&mut self, screen: Screen) {
        if screen != self.screen {
            self.cancel_attempts();
            self.set_tone(false, self.tone_hz);
            self.screen = screen;
            if screen == Screen::Settings {
                self.refresh_devices();
            }
        }
    }

    /// Drop in-flight recordings and stale results (without saving).
    pub(crate) fn cancel_attempts(&mut self) {
        self.range_training.reset();
        self.crescendo = CrescendoState {
            att: Attempt::default(),
            frames: Vec::new(),
            result: None,
            ..self.crescendo
        };
        self.hum = HumState {
            att: Attempt::default(),
            frames: Vec::new(),
            result: None,
            live_resonance: None,
            ..self.hum
        };
        self.trill = TrillState {
            att: Attempt::default(),
            frames: Vec::new(),
            result: None,
            ..self.trill
        };
        self.breath = BreathState {
            att: Attempt::default(),
            exhales: Vec::new(),
            result: None,
            plan: self.breath.plan,
        };
        self.range = new_range();
        self.matching = new_match(self.matching.rounds, self.matching.seed);
        self.calib = new_calib();
        self.tone_until = None;
    }

    /// The audio clock (seconds), or 0 before any audio arrived.
    pub(crate) fn now(&self) -> f32 {
        self.latest.map_or(0.0, |f| f.t)
    }

    /// Whether timed attempts can start (audio is flowing).
    pub(crate) fn can_start(&self) -> bool {
        self.input.is_some() && self.latest.is_some()
    }

    pub(crate) fn set_tone(&mut self, on: bool, hz: f32) {
        self.tone_hz = hz;
        if on && self.tone.is_none() && self.tone_pending.is_none() {
            self.tone_message = None;
            match PendingTone::start(self.output_device.clone()) {
                Ok(p) => self.tone_pending = Some(p),
                Err(e) => self.tone_message = Some(e),
            }
        }
        if let Some(p) = &self.tone_pending {
            p.preset(hz, self.tone_volume, on);
        }
        if let Some(t) = &self.tone {
            t.set_hz(hz);
            t.set_volume(self.tone_volume);
            t.set_playing(on);
        }
        if !on {
            self.tone_until = None;
        }
    }

    pub(crate) fn tone_playing(&self) -> bool {
        self.tone.as_ref().is_some_and(|t| t.is_playing()) || self.tone_pending.is_some()
    }

    // ---- frame routing ---------------------------------------------------

    /// Hand a frame to whichever exercise is recording on the current screen.
    pub(crate) fn route_frame(&mut self, f: Frame) {
        match self.screen {
            Screen::Range => self.range_training_frame(f),
            Screen::Exercise(ExerciseKind::Crescendo)
                if self.crescendo.att.phase == Phase::Running =>
            {
                self.crescendo.frames.push(f);
            }
            Screen::Exercise(ExerciseKind::Humming) => {
                if let Some(r) = f.resonance() {
                    let prev = self.hum.live_resonance.unwrap_or(r);
                    self.hum.live_resonance = Some(prev + 0.08 * (r - prev));
                } else if f.hz.is_none() {
                    // Fade the meter while nothing is voiced.
                    self.hum.live_resonance = self
                        .hum
                        .live_resonance
                        .map(|v| v * 0.97)
                        .filter(|v| *v > 1.0);
                }
                if self.hum.att.phase == Phase::Running {
                    self.hum.frames.push(f);
                }
            }
            Screen::Exercise(ExerciseKind::LipTrill) if self.trill.att.phase == Phase::Running => {
                let rel = self.trill.att.elapsed(f.t);
                self.trill.frames.push(Frame { t: rel, ..f });
            }
            Screen::Exercise(ExerciseKind::Breathing)
                if self.breath.att.phase == Phase::Running =>
            {
                let rel = self.breath.att.elapsed(f.t);
                if let Some(s) = self.breath.plan.state_at(rel)
                    && s.phase == crate::scoring::BreathPhase::Exhale
                {
                    let c = s.cycle as usize;
                    if self.breath.exhales.len() <= c {
                        self.breath.exhales.resize_with(c + 1, Vec::new);
                    }
                    self.breath.exhales[c].push(f);
                }
            }
            Screen::Exercise(ExerciseKind::PitchRange)
                if self.range.att.phase == Phase::Running =>
            {
                self.range.tracker.push(&f);
            }
            Screen::Exercise(ExerciseKind::PitchMatch) => {
                if self.matching.step == MatchStep::Sing
                    && self.matching.att.phase == Phase::Running
                    && let Some(t) = &mut self.matching.tracker
                {
                    // Through speakers the replayed note reaches the microphone dead on
                    // pitch, so it must not count as singing. The round clock runs on.
                    let heard = if f.t < self.matching.replay_until {
                        Frame::unvoiced(f.t, f.db)
                    } else {
                        f
                    };
                    self.matching.status = t.push(&heard);
                }
            }
            Screen::Settings if self.calib.att.phase == Phase::Running => {
                self.calib.frames.push(f);
            }
            _ => {}
        }
    }

    // ---- time-driven transitions ------------------------------------------

    /// Advance count-ins, timers and round changes; called once per pump with the audio clock.
    pub(crate) fn tick(&mut self, now: f32) {
        if let Some(until) = self.tone_until
            && now >= until
        {
            self.set_tone(false, self.tone_hz);
        }
        match self.screen {
            Screen::Range => self.tick_range_training(now),
            Screen::Exercise(ExerciseKind::Crescendo) => {
                if self.crescendo.att.advance(now)
                    && let Some(i) = &self.input
                {
                    i.restart_demo(self.crescendo.secs);
                }
                if self.crescendo.att.phase == Phase::Running
                    && self.crescendo.att.elapsed(now) >= self.crescendo.secs
                {
                    self.finish_crescendo(now);
                }
            }
            Screen::Exercise(ExerciseKind::Humming) => {
                self.hum.att.advance(now);
                if self.hum.att.phase == Phase::Running
                    && self.hum.att.elapsed(now) >= self.hum.secs
                {
                    self.finish_hum();
                }
            }
            Screen::Exercise(ExerciseKind::LipTrill) => {
                self.trill.att.advance(now);
                let secs = CONTOURS[self.trill.contour].secs;
                if self.trill.att.phase == Phase::Running && self.trill.att.elapsed(now) >= secs {
                    self.finish_trill();
                }
            }
            Screen::Exercise(ExerciseKind::Breathing) => {
                self.breath.att.advance(now);
                if self.breath.att.phase == Phase::Running
                    && self
                        .breath
                        .plan
                        .state_at(self.breath.att.elapsed(now))
                        .is_none()
                {
                    self.finish_breathing(true);
                }
            }
            Screen::Exercise(ExerciseKind::PitchMatch) => self.tick_match(now),
            Screen::Settings => {
                self.calib.att.advance(now);
                if self.calib.att.phase == Phase::Running
                    && self.calib.att.elapsed(now) >= CALIB_SECS
                {
                    self.finish_calibration();
                }
            }
            _ => {}
        }
    }

    /// Make the demo voice behave like a singer doing the current exercise.
    fn drive_demo(&self, now: f32) {
        let Some(input) = self.input.as_ref().filter(|i| i.is_demo()) else {
            return;
        };
        let (mode, gate, hz) = match self.screen {
            Screen::Range => {
                let state = &self.range_training;
                let singing = state.step == crate::ui_range::RangeStep::Sing;
                let hz = state.session.map_or(220.0, |session| {
                    let secs = session.exercise.contour.secs;
                    // A tenth of a second behind the target, like a real singer.
                    let frac = ((now - state.step_t - 0.12) / secs).clamp(0.0, 1.0);
                    midi_to_hz(session.target_at(frac))
                });
                let swell = state.session.is_some_and(|session| {
                    session.exercise.direction == crate::range::Direction::Swell
                });
                let mode = if swell {
                    DemoMode::Arch
                } else {
                    DemoMode::Steady
                };
                (mode, singing, hz)
            }
            Screen::Exercise(ExerciseKind::Crescendo) => (
                DemoMode::Swell,
                true,
                midi_to_hz(self.crescendo.target_midi as f32),
            ),
            Screen::Exercise(ExerciseKind::Humming) => (
                DemoMode::Steady,
                self.hum.att.phase == Phase::Running,
                midi_to_hz(self.hum.target_midi as f32),
            ),
            Screen::Exercise(ExerciseKind::LipTrill) => {
                let c = &CONTOURS[self.trill.contour];
                let start = midi_to_hz(self.trill.start_midi as f32);
                let running = self.trill.att.phase == Phase::Running;
                // Follow the contour a tenth of a second late, like a real singer.
                let frac = ((self.trill.att.elapsed(now) - 0.12) / c.secs).clamp(0.0, 1.0);
                (DemoMode::Steady, running, c.hz_at(start, frac))
            }
            Screen::Exercise(ExerciseKind::Breathing) => {
                let rel = self.breath.att.elapsed(now);
                let hissing = self.breath.att.phase == Phase::Running
                    && self.breath.plan.state_at(rel).is_some_and(|s| {
                        s.phase == crate::scoring::BreathPhase::Exhale
                            && (0.04..0.9).contains(&s.progress)
                    });
                (DemoMode::Hiss, hissing, 220.0)
            }
            Screen::Exercise(ExerciseKind::PitchRange) => {
                const STAIRS: [i32; 12] = [57, 53, 48, 45, 50, 57, 64, 69, 74, 77, 72, 60];
                let step = (self.range.att.elapsed(now) / 0.7).max(0.0) as usize;
                let midi = STAIRS[step.min(STAIRS.len() - 1)];
                (
                    DemoMode::Steady,
                    self.range.att.phase == Phase::Running && step < STAIRS.len(),
                    midi_to_hz(midi as f32),
                )
            }
            Screen::Exercise(ExerciseKind::PitchMatch) => {
                let target = self
                    .matching
                    .targets
                    .get(self.matching.round)
                    .copied()
                    .unwrap_or(57);
                let since = now - self.matching.step_t;
                let singing = self.matching.step == MatchStep::Sing && since > 0.5;
                // Slide in from 4 semitones away, as people do.
                let k = ((since - 0.5) / 0.7).clamp(0.0, 1.0);
                let off = 4.0 * (1.0 - k) * (1.0 - k);
                (DemoMode::Steady, singing, midi_to_hz(target as f32 + off))
            }
            _ => (DemoMode::Steady, false, 220.0),
        };
        input.demo_control(mode, gate);
        input.set_demo_hz(hz);
    }

    // ---- exercises: crescendo ----------------------------------------------

    pub(crate) fn start_crescendo(&mut self) {
        let now = self.now();
        let (target, secs) = (self.crescendo.target_midi, self.crescendo.secs);
        self.crescendo = new_crescendo(target);
        self.crescendo.secs = secs;
        self.crescendo.att.begin(now, COUNT_IN_SECS);
    }

    fn finish_crescendo(&mut self, _now: f32) {
        self.crescendo.att.phase = Phase::Done;
        let hz = midi_to_hz(self.crescendo.target_midi as f32);
        let Some(r) = analyze_crescendo(&self.crescendo.frames, hz, self.crescendo.secs) else {
            self.crescendo.att.message = Some("No voiced sound was detected, so there is nothing to score. Try again a little louder or closer to the mic.".into());
            return;
        };
        let new = NewResult {
            kind: ExerciseKind::Crescendo.id().into(),
            lowest_hz: Some(r.lowest_hz as f64),
            highest_hz: Some(r.highest_hz as f64),
            resonance_score: None,
            completed: r.completed,
            metrics: json!({
                "target_midi": self.crescendo.target_midi,
                "target_note": midi_name(self.crescendo.target_midi),
                "planned_secs": self.crescendo.secs,
                "demo_input": self.is_demo(),
                "result": r,
                "overall_score": r.overall_score,
            }),
        };
        self.celebrate(r.overall_score);
        self.crescendo.result = Some(r);
        let (id, msg) = self.store(new);
        self.crescendo.att.saved_id = id;
        self.crescendo.att.message = msg;
    }

    /// Stop an attempt early and score what was recorded.
    pub(crate) fn stop_crescendo(&mut self) {
        if self.crescendo.att.phase == Phase::Running {
            self.finish_crescendo(self.now());
        } else {
            self.cancel_attempts();
        }
    }

    // ---- humming ---------------------------------------------------------------

    pub(crate) fn start_hum(&mut self) {
        let now = self.now();
        let (target, secs) = (self.hum.target_midi, self.hum.secs);
        self.hum = new_hum(target);
        self.hum.secs = secs;
        self.hum.att.begin(now, COUNT_IN_SECS);
    }

    pub(crate) fn finish_hum(&mut self) {
        self.hum.att.phase = Phase::Done;
        let hz = midi_to_hz(self.hum.target_midi as f32);
        let Some(r) = analyze_hum(&self.hum.frames, hz, self.hum.secs) else {
            self.hum.att.message = Some("No steady hum was detected, so there is nothing to score. Try humming a little louder.".into());
            return;
        };
        let new = NewResult {
            kind: ExerciseKind::Humming.id().into(),
            lowest_hz: Some(r.hold.lowest_hz as f64),
            highest_hz: Some(r.hold.highest_hz as f64),
            resonance_score: r.resonance_score.map(f64::from),
            completed: r.completed,
            metrics: json!({
                "target_midi": self.hum.target_midi,
                "target_note": midi_name(self.hum.target_midi),
                "planned_secs": self.hum.secs,
                "demo_input": self.is_demo(),
                "result": r,
                "overall_score": r.overall_score,
            }),
        };
        self.celebrate(r.overall_score);
        self.hum.result = Some(r);
        let (id, msg) = self.store(new);
        self.hum.att.saved_id = id;
        self.hum.att.message = msg;
    }

    // ---- lip trill ---------------------------------------------------------------

    pub(crate) fn start_trill(&mut self) {
        let now = self.now();
        let (c, s) = (self.trill.contour, self.trill.start_midi);
        self.trill = new_trill(s);
        self.trill.contour = c;
        self.trill.att.begin(now, COUNT_IN_SECS);
    }

    pub(crate) fn finish_trill(&mut self) {
        self.trill.att.phase = Phase::Done;
        let contour = &CONTOURS[self.trill.contour];
        let start_hz = midi_to_hz(self.trill.start_midi as f32);
        let Some(r) = analyze_trill(&self.trill.frames, start_hz, contour, contour.secs) else {
            self.trill.att.message = Some("No pitched sound was detected, so there is nothing to score. Keep the lips buzzing and the voice on.".into());
            return;
        };
        let new = NewResult {
            kind: ExerciseKind::LipTrill.id().into(),
            lowest_hz: Some(r.lowest_hz as f64),
            highest_hz: Some(r.highest_hz as f64),
            resonance_score: None,
            completed: r.completed,
            metrics: json!({
                "contour": contour.name,
                "start_midi": self.trill.start_midi,
                "start_note": midi_name(self.trill.start_midi),
                "demo_input": self.is_demo(),
                "result": r,
                "overall_score": r.overall_score,
            }),
        };
        self.celebrate(r.overall_score);
        self.trill.result = Some(r);
        let (id, msg) = self.store(new);
        self.trill.att.saved_id = id;
        self.trill.att.message = msg;
    }

    // ---- breathing ---------------------------------------------------------------

    pub(crate) fn start_breathing(&mut self) {
        let now = self.now();
        let plan = self.breath.plan;
        self.breath = new_breath(plan);
        self.breath.exhales = vec![Vec::new(); plan.cycles as usize];
        self.breath.att.begin(now, COUNT_IN_SECS);
    }

    pub(crate) fn finish_breathing(&mut self, completed_all: bool) {
        self.breath.att.phase = Phase::Done;
        let plan = self.breath.plan;
        let mut exhales = self.breath.exhales.clone();
        exhales.resize_with(plan.cycles as usize, Vec::new);
        let mut r = analyze_breathing(&exhales, plan, self.gate_db());
        if !completed_all {
            r.completed = false;
        }
        if r.longest_secs <= 0.0 {
            self.breath.att.message = Some("No hissed breath was heard. Try an 'sss' a little closer to the mic, or recalibrate in Settings.".into());
            return;
        }
        let new = NewResult {
            kind: ExerciseKind::Breathing.id().into(),
            lowest_hz: None,
            highest_hz: None,
            resonance_score: None,
            completed: r.completed,
            metrics: json!({
                "demo_input": self.is_demo(),
                "result": r,
                "overall_score": r.overall_score,
            }),
        };
        self.celebrate(r.overall_score);
        self.breath.result = Some(r);
        let (id, msg) = self.store(new);
        self.breath.att.saved_id = id;
        self.breath.att.message = msg;
    }

    // ---- pitch range ---------------------------------------------------------------

    pub(crate) fn start_range(&mut self) {
        let now = self.now();
        self.range = new_range();
        // No count-in: the exploration is free-form.
        self.range.att.begin(now, 0.0);
        self.range.att.phase = Phase::Running;
    }

    pub(crate) fn finish_range(&mut self) {
        self.range.att.phase = Phase::Done;
        let t = &self.range.tracker;
        let (Some(lo), Some(hi)) = (t.lowest_hz, t.highest_hz) else {
            self.range.att.message = Some("No held notes were detected; nothing to save.".into());
            return;
        };
        let span = t.span_semitones().unwrap_or(0.0);
        let new = NewResult {
            kind: ExerciseKind::PitchRange.id().into(),
            lowest_hz: Some(lo as f64),
            highest_hz: Some(hi as f64),
            resonance_score: None,
            completed: span >= 1.0,
            metrics: json!({
                "lowest_note": crate::notes::NoteReading::from_hz(lo).map(|n| n.label()),
                "highest_note": crate::notes::NoteReading::from_hz(hi).map(|n| n.label()),
                "span_semitones": span,
                "duration_secs": self.now() - self.range.att.t_start,
                "demo_input": self.is_demo(),
            }),
        };
        if span >= 12.0 {
            self.fx.confetti_requested = true;
        }
        let (id, msg) = self.store(new);
        self.range.att.saved_id = id;
        self.range.att.message = msg;
    }

    // ---- pitch match ---------------------------------------------------------------

    pub(crate) fn start_match(&mut self) {
        let now = self.now();
        // The pool follows the singer: around their voice type, or their measured range.
        let (lo, hi) = self.match_pool();
        let seed = (now.to_bits() ^ self.matching.seed.wrapping_mul(2_654_435_761)).wrapping_add(7);
        let rounds = self.matching.rounds;
        self.matching = new_match(rounds, seed);
        self.matching.targets = pick_match_targets(seed, lo, hi, rounds);
        self.matching.att.begin(now, 1.2);
        self.matching.step_t = self.matching.att.t_start;
    }

    /// MIDI pool for matching targets.
    pub(crate) fn match_pool(&self) -> (i32, i32) {
        let base = self.crescendo.target_midi;
        let measured = self.home.as_ref().and_then(|(_, d)| match d.range {
            (Some(lo), Some(hi)) if hi > lo => Some((
                hz_to_midi(lo as f32).ceil() as i32 + 1,
                hz_to_midi(hi as f32).floor() as i32 - 1,
            )),
            _ => None,
        });
        match measured {
            Some((lo, hi)) if hi - lo >= 5 => (lo, hi),
            _ => (base - 4, base + 7),
        }
    }

    fn begin_round(&mut self, now: f32) {
        self.matching.step = MatchStep::Listen;
        self.matching.step_t = now;
        self.matching.tracker = None;
        self.matching.status = MatchStatus::Searching;
        if let Some(&t) = self.matching.targets.get(self.matching.round) {
            self.set_tone(true, midi_to_hz(t as f32));
            self.tone_until = Some(now + MATCH_LISTEN_SECS - MATCH_TONE_TAIL_SECS);
        }
    }

    /// Replay the reference note of the current round. Nothing is scored while it sounds.
    pub(crate) fn replay_match_tone(&mut self) {
        if let Some(&t) = self.matching.targets.get(self.matching.round) {
            let until = self.now() + MATCH_REPLAY_SECS;
            self.set_tone(true, midi_to_hz(t as f32));
            self.tone_until = Some(until);
            self.matching.replay_until = until + MATCH_TONE_TAIL_SECS;
        }
    }

    fn tick_match(&mut self, now: f32) {
        if self.matching.att.phase == Phase::CountIn && self.matching.att.advance(now) {
            self.begin_round(now);
            return;
        }
        if self.matching.att.phase != Phase::Running {
            return;
        }
        let since = now - self.matching.step_t;
        match self.matching.step {
            MatchStep::Listen if since >= MATCH_LISTEN_SECS => {
                let hz = midi_to_hz(self.matching.targets[self.matching.round] as f32);
                self.matching.tracker = Some(MatchTracker::new(
                    hz,
                    MATCH_TOLERANCE_CENTS,
                    MATCH_HOLD_SECS,
                    true,
                ));
                self.matching.step = MatchStep::Sing;
                self.matching.step_t = now;
            }
            MatchStep::Sing => {
                let hit = self.matching.tracker.as_ref().is_some_and(|t| t.is_hit());
                if hit || since >= MATCH_SING_SECS {
                    if let Some(t) = &self.matching.tracker {
                        self.matching.outcomes.push(t.outcome());
                    }
                    if hit {
                        self.fx.ripple_requested = Some(theme::GOLD);
                        if self.matching.round + 1 == self.matching.rounds {
                            self.fx.confetti_requested = true;
                        }
                    }
                    self.matching.step = MatchStep::Pause { hit };
                    self.matching.step_t = now;
                }
            }
            MatchStep::Pause { .. } if since >= MATCH_PAUSE_SECS => {
                if self.matching.round + 1 >= self.matching.rounds {
                    self.finish_match();
                } else {
                    self.matching.round += 1;
                    self.begin_round(now);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn finish_match(&mut self) {
        self.matching.att.phase = Phase::Done;
        self.set_tone(false, self.tone_hz);
        let Some(r) = analyze_match(&self.matching.outcomes) else {
            self.matching.att.message = Some("The game ended before any round finished.".into());
            return;
        };
        let notes: Vec<String> = self
            .matching
            .targets
            .iter()
            .map(|m| midi_name(*m))
            .collect();
        let new = NewResult {
            kind: ExerciseKind::PitchMatch.id().into(),
            lowest_hz: None,
            highest_hz: None,
            resonance_score: None,
            completed: r.completed,
            metrics: json!({
                "targets": notes,
                "demo_input": self.is_demo(),
                "result": r,
                "overall_score": r.overall_score,
            }),
        };
        self.celebrate(r.overall_score);
        self.matching.result = Some(r);
        let (id, msg) = self.store(new);
        self.matching.att.saved_id = id;
        self.matching.att.message = msg;
    }

    // ---- calibration ---------------------------------------------------------------

    pub(crate) fn start_calibration(&mut self) {
        let now = self.now();
        self.calib = new_calib();
        self.calib.att.begin(now, 1.0);
    }

    fn finish_calibration(&mut self) {
        self.calib.att.phase = Phase::Done;
        let Some(c) = calibrate_noise(&self.calib.frames) else {
            self.calib.message = Some("Not enough audio was heard to measure the room. Check that the microphone is working.".into());
            return;
        };
        self.calib.result = Some(c);
        if self.is_demo() {
            // Its noise is made up, and a gate set from it would outlast the demo voice.
            self.calib.message = Some(
                "Not saved: this is the demo voice's made-up room. Switch to your microphone to measure yours.".into(),
            );
            return;
        }
        self.save_calibration(c);
    }

    /// Store a calibration for the active singer (or for this session only without one).
    pub(crate) fn save_calibration(&mut self, c: NoiseCalibration) {
        match (&self.db, self.current_user) {
            (Some(db), Some(uid)) => {
                match db.set_calibration(uid, Some((c.noise_floor_db as f64, c.gate_db as f64))) {
                    Ok(_) => {
                        self.calib.message = Some("Saved to this singer's profile.".into());
                        self.reload_users();
                    }
                    Err(e) => {
                        self.session_gate = Some(c.gate_db);
                        self.calib.message = Some(format!(
                            "Could not save ({e:#}); using it for this session only."
                        ));
                    }
                }
            }
            _ => {
                self.session_gate = Some(c.gate_db);
                self.calib.message =
                    Some("No profile selected: applied for this session only.".into());
            }
        }
        self.apply_gate();
    }

    /// Forget the active singer's calibration.
    pub(crate) fn clear_calibration(&mut self) {
        self.session_gate = None;
        if let (Some(db), Some(uid)) = (&self.db, self.current_user)
            && let Err(e) = db.set_calibration(uid, None)
        {
            self.status = Some(format!("Could not clear the calibration: {e:#}"));
        }
        self.reload_users();
        self.apply_gate();
        self.calib = new_calib();
    }

    // ---- misc -------------------------------------------------------------------

    /// Confetti for a great score.
    pub(crate) fn celebrate(&mut self, score: f32) {
        if score >= 75.0 {
            self.fx.confetti_requested = true;
        }
    }
}

impl Default for VocalForgeApp {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VocalForgeApp {
    fn drop(&mut self) {
        self.end_session();
    }
}

fn open_db() -> (Option<Db>, String, Option<String>) {
    let fallback = |first: String| match Db::open_in_memory() {
        Ok(db) => (
            Some(db),
            "in memory (not saved)".to_owned(),
            Some(format!("{first}; using a temporary in-memory database")),
        ),
        Err(e2) => (None, "unavailable".into(), Some(format!("{first}; {e2:#}"))),
    };
    let path = match crate::db::default_db_path() {
        Ok(p) => p,
        Err(e) => return fallback(format!("{e:#}")),
    };
    let shown = path.display().to_string();
    match Db::open(&path) {
        Ok(db) => (Some(db), shown, None),
        Err(e) => fallback(format!("{e:#}")),
    }
}

/// Command-line options.
#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    /// `--tour DIR`: run a scripted demo-voice tour and save screenshots in DIR.
    pub tour_dir: Option<std::path::PathBuf>,
    /// `--demo`: start with the synthetic demo voice instead of a microphone.
    pub demo: bool,
    /// `--phone`: open a phone-sized window.
    pub phone: bool,
    /// `--help`
    pub help: bool,
}

impl Cli {
    /// Parse arguments (without the program name). Unknown flags are an error.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
        let mut cli = Cli::default();
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--tour" => {
                    cli.tour_dir = Some(it.next().ok_or("--tour needs a directory")?.into());
                    cli.demo = true;
                }
                "--demo" => cli.demo = true,
                "--phone" => cli.phone = true,
                "-h" | "--help" => cli.help = true,
                other => return Err(format!("unknown option {other:?} (try --help)")),
            }
        }
        Ok(cli)
    }
}

/// Usage text.
pub const USAGE: &str = "Vocal Forge: a desktop voice trainer\n\n\
USAGE: vocal-forge [--demo] [--phone] [--tour DIR]\n\n\
  --demo       start with the synthetic demo voice instead of the microphone\n\
  --phone      open a window the size of a phone held upright
  --tour DIR   run a scripted tour with the demo voice (temporary data) and save\n\
               screenshots into DIR, then exit\n\
  -h, --help   show this text\n\n\
Data lives in $VOCAL_FORGE_DB or the platform data directory.";

/// Start the native window.
pub fn run() -> eframe::Result {
    let cli = match Cli::parse(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if cli.help {
        println!("{USAGE}");
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Vocal Forge")
            .with_inner_size(if cli.phone {
                [390.0, 844.0]
            } else if cli.tour_dir.is_some() {
                [1180.0, 1120.0]
            } else {
                [1180.0, 800.0]
            })
            .with_min_inner_size([360.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Vocal Forge",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            let mut app = if let Some(dir) = cli.tour_dir.clone() {
                let mut a = VocalForgeApp::with_db(
                    Db::open_in_memory().ok(),
                    "temporary tour data".into(),
                    None,
                );
                crate::tour::prepare(&mut a, dir);
                a
            } else {
                let mut a = VocalForgeApp::new();
                if cli.demo {
                    a.use_demo_input();
                }
                a
            };
            app.last_frame_time = 0.0;
            Ok(Box::new(app))
        }),
    )
}

impl eframe::App for VocalForgeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.window(ui);
    }
}

impl VocalForgeApp {
    /// One frame of the whole window: top bar, status bar and current screen.
    fn window(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let now_t = ctx.input(|i| i.time);
        let dt = (now_t - self.last_frame_time).clamp(0.0, 0.1) as f32;
        self.last_frame_time = now_t;
        self.pump_audio();
        crate::tour::step(self, &ctx);

        let phone = theme::is_phone(ui);
        let chrome = egui::Frame::new()
            .fill(theme::PANEL)
            .inner_margin(Margin::symmetric(18, 8))
            .stroke(Stroke::new(1.0, theme::STROKE));
        egui::Panel::top("top")
            .frame(chrome)
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .frame(chrome.inner_margin(Margin::symmetric(18, 5)))
            .show(ui, |ui| self.status_bar(ui));
        let mut area = ui.max_rect();
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(if phone { 16 } else { 26 }, 18)),
            )
            .show(ui, |ui| {
                area = ui.max_rect();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(1180.0));
                        match self.screen {
                            Screen::Welcome => self.welcome(ui),
                            Screen::Home => self.home_screen(ui),
                            Screen::Exercise(k) => self.exercise(ui, k),
                            Screen::Range => self.range_training_screen(ui),
                            Screen::Profiles => self.profiles(ui),
                            Screen::History => self.history_screen(ui),
                            Screen::Settings => self.settings(ui),
                        }
                    });
            });
        self.fx.draw(&ctx, area, dt);
        let animating = self.input.is_some()
            || self.input_pending.is_some()
            || self.tone_playing()
            || self.fx.active()
            || self.tour.is_some()
            || matches!(
                self.screen,
                Screen::Home | Screen::Exercise(_) | Screen::Welcome
            );
        if animating {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if self.screen == Screen::History && self.current_user.is_some() {
            // Progress also shows day-dependent streaks; refresh it while idle.
            ctx.request_repaint_after(Duration::from_secs(30));
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let phone = theme::is_phone(ui);
        ui.horizontal(|ui| {
            // Logo: three little voice bars + wordmark.
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), egui::Sense::click());
            for (i, h) in [0.45f32, 1.0, 0.7].iter().enumerate() {
                let x = rect.left() + 4.0 + i as f32 * 9.0;
                let bar = egui::Rect::from_min_max(
                    egui::pos2(x, rect.center().y - 11.0 * h),
                    egui::pos2(x + 6.0, rect.center().y + 11.0 * h),
                );
                ui.painter().rect_filled(
                    bar,
                    CornerRadius::same(3),
                    [theme::TEAL, theme::ACCENT, theme::CORAL][i],
                );
            }
            if resp.clicked() && self.current_user.is_some() {
                self.set_screen(Screen::Home);
            }
            // A phone has room for the logo or the menu names, not both.
            if phone {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().button_padding.x = 8.0;
            } else {
                ui.label(RichText::new("Vocal Forge").size(21.0).strong());
                ui.add_space(14.0);
            }
            let active_user = self.current_user.is_some();
            for (label, screen) in [
                ("Home", Screen::Home),
                ("History", Screen::History),
                ("Settings", Screen::Settings),
            ] {
                let selected = self.screen == screen
                    || (screen == Screen::Home && matches!(self.screen, Screen::Exercise(_)));
                let text = RichText::new(label).size(15.5).color(if selected {
                    theme::TEXT
                } else {
                    theme::TEXT_DIM
                });
                let enabled = active_user || screen == Screen::Settings;
                let r = ui.add_enabled(
                    enabled,
                    egui::Button::new(text)
                        .fill(if selected {
                            theme::CARD_HI
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE),
                );
                if r.clicked() {
                    self.set_screen(screen);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.user_menu(ui, phone);
            });
        });
    }

    fn user_menu(&mut self, ui: &mut egui::Ui, phone: bool) {
        let (id, name) = match self.user() {
            Some(u) => (u.id, u.name.clone()),
            None => (0, "No singer".to_owned()),
        };
        // The menu itself lists every name in full, with its avatar.
        let shown = if phone {
            shorten(&name, 9)
        } else {
            name.clone()
        };
        let users = self.users.clone();
        let mut action: Option<Option<i64>> = None;
        let mut manage = false;
        ui.menu_button(RichText::new(format!("  {shown}  ")).size(15.5), |ui| {
            ui.set_min_width(190.0);
            for u in &users {
                ui.horizontal(|ui| {
                    theme::avatar(ui, u.id, &u.name, 22.0);
                    if ui
                        .selectable_label(Some(u.id) == self.current_user, &u.name)
                        .clicked()
                    {
                        action = Some(Some(u.id));
                        ui.close();
                    }
                });
            }
            ui.separator();
            if ui.button("Who's practising?").clicked() {
                action = Some(None);
                ui.close();
            }
            if ui.button("Manage profiles…").clicked() {
                manage = true;
                ui.close();
            }
        });
        if self.current_user.is_some() && !phone {
            theme::avatar(ui, id, &name, 28.0);
        }
        match action {
            Some(Some(id)) => {
                self.select_user(Some(id));
                self.set_screen(Screen::Home);
            }
            Some(None) => self.set_screen(Screen::Welcome),
            None => {}
        }
        if manage {
            self.set_screen(Screen::Profiles);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        // On a phone long messages wrap, and the data folder is left to Settings.
        let phone = theme::is_phone(ui);
        let row = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(phone);
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, row, |ui| {
            let (color, text) = if self.input_pending.is_some() {
                (theme::GOLD, "Opening the microphone…".to_owned())
            } else if let Some(i) = &self.input {
                if self.input_message.is_some() {
                    (theme::CORAL, i.label())
                } else if i.is_demo() {
                    (theme::GOLD, i.label())
                } else {
                    (theme::GREEN, i.label())
                }
            } else {
                (theme::CORAL, "No microphone".to_owned())
            };
            let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.5, color);
            ui.label(RichText::new(text).small().color(theme::TEXT_DIM));
            ui.label(
                RichText::new(format!("gate {:.0} dB", self.gate_db()))
                    .small()
                    .color(theme::TEXT_DIM),
            );
            if let Some(i) = &self.input {
                let d = i.dropped_samples();
                if d > 0 {
                    ui.label(
                        RichText::new(format!("{d} samples dropped"))
                            .small()
                            .color(theme::GOLD),
                    );
                }
            }
            if let Some(s) = &self.status {
                ui.label(RichText::new(s).small().color(theme::CORAL));
            }
            if phone {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("data: {}", self.db_location))
                        .small()
                        .color(theme::TEXT_DIM),
                );
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::UserInput;
    use crate::notes::midi_to_hz;
    use crate::ui_range::RangeStep;

    fn app_with_user() -> VocalForgeApp {
        let db = Db::open_in_memory().unwrap();
        db.create_user(&UserInput {
            name: "Ada".into(),
            voice_type: Some("Tenor".into()),
            notes: None,
        })
        .unwrap();
        VocalForgeApp::with_db(Some(db), "memory".into(), None)
    }

    /// Feed `secs` of synthetic frames at 100 fps from `from`, with a fresh `tick` each frame.
    fn feed(app: &mut VocalForgeApp, from: f32, secs: f32, make: impl Fn(f32) -> Frame) -> f32 {
        let mut t = from;
        let end = from + secs;
        while t < end {
            app.ingest(make(t));
            app.tick(t);
            t += 0.01;
        }
        t
    }

    #[test]
    fn home_data_refreshes_when_the_local_day_or_hour_changes() {
        let mut app = app_with_user();
        let uid = app.current_user.unwrap();
        // Set a fixed local calendar time, independent of the machine's time zone.
        let set_local = |app: &VocalForgeApp, day: u32, hour: u32, minute: u32| {
            app.db
                .as_ref()
                .unwrap()
                .set_test_local_time(day, hour, minute)
        };
        let evening = set_local(&app, 0, 23, 50);
        {
            let db = app.db.as_ref().unwrap();
            let sid = db.start_session(uid).unwrap().id;
            let r = db
                .record_result(
                    sid,
                    &NewResult {
                        kind: "humming".into(),
                        completed: true,
                        metrics: json!({ "overall_score": 80.0 }),
                        ..Default::default()
                    },
                )
                .unwrap();
            db.set_test_result_time(r.id, &evening);
        }

        let before = app.home_data().unwrap();
        assert_eq!(before.hour, 23);
        assert_eq!(before.weekday, 1);
        assert_eq!(greeting(before.hour), "Good evening");
        assert_eq!(before.done_today, ["humming"]);
        assert_eq!(before.week, [0, 0, 0, 0, 0, 0, 1]);
        assert!(before.streaks.done_today);

        // Within the same hour the cache is reused. Mark it to tell a hit from a reload.
        app.home
            .as_mut()
            .unwrap()
            .1
            .done_today
            .push("cached marker".into());
        set_local(&app, 0, 23, 59);
        assert_eq!(
            app.home_data().unwrap().done_today,
            ["humming", "cached marker"]
        );

        // Local midnight: a new day clears the daily checklist without a save.
        set_local(&app, 1, 0, 0);
        let midnight = app.home_data().unwrap();
        assert_eq!(midnight.hour, 0);
        assert_eq!(midnight.weekday, 2);
        assert_eq!(greeting(midnight.hour), "Still up");
        assert!(midnight.done_today.is_empty());
        assert_eq!(midnight.week, [0, 0, 0, 0, 0, 1, 0]);
        assert_eq!(midnight.streaks.current, 1);
        assert!(!midnight.streaks.done_today);
        assert_eq!(midnight.best["humming"], 80.0);

        // A new hour on the same day updates the greeting.
        set_local(&app, 1, 5, 0);
        let morning = app.home_data().unwrap();
        assert_eq!(morning.weekday, 2);
        assert_eq!(greeting(morning.hour), "Good morning");
        assert!(morning.done_today.is_empty());
        assert_eq!(morning.streaks.current, 1);

        set_local(&app, 2, 5, 0);
        let expired = app.home_data().unwrap();
        assert_eq!(expired.streaks.current, 0);
        assert_eq!(expired.streaks.best, 1);

        // Exactly one week later the hour and weekday match, but the day does not.
        set_local(&app, 0, 23, 50);
        assert_eq!(app.home_data().unwrap().done_today, ["humming"]);
        set_local(&app, 7, 23, 50);
        let week_later = app.home_data().unwrap();
        assert_eq!((week_later.hour, week_later.weekday), (23, 1));
        assert!(week_later.done_today.is_empty());
        assert_eq!(week_later.week, [0; 7]);

        // Changing the clock back to the original evening restores that day's data.
        set_local(&app, 0, 23, 50);
        assert_eq!(app.home_data().unwrap().done_today, ["humming"]);
    }

    #[test]
    fn long_names_are_shortened() {
        assert_eq!(shorten("Sam", 9), "Sam");
        assert_eq!(shorten("Christine", 9), "Christine", "exactly at the limit");
        assert_eq!(shorten("Christopher", 9), "Christop…");
        assert_eq!(
            shorten("Zoë-Élise Ångström", 5),
            "Zoë-…",
            "whole characters"
        );
    }

    #[test]
    fn greeting_and_day_labels() {
        assert_eq!(greeting(7), "Good morning");
        assert_eq!(greeting(13), "Good afternoon");
        assert_eq!(greeting(21), "Good evening");
        assert_eq!(greeting(2), "Still up");
        // Wednesday (2): the last seven days are Thu..Wed.
        assert_eq!(
            day_labels(2, 7),
            ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]
        );
        assert_eq!(day_labels(0, 3), ["Sat", "Sun", "Mon"]);
        assert!(day_labels(0, 0).is_empty());
    }

    #[test]
    fn attempt_lifecycle() {
        let mut a = Attempt::default();
        assert!(!a.active() && !a.advance(5.0));
        a.begin(10.0, 2.5);
        assert!(a.active() && a.phase == Phase::CountIn);
        assert!(!a.advance(11.0));
        assert!((a.elapsed(11.0) + 1.5).abs() < 1e-6);
        assert!(a.advance(12.5), "starts exactly once");
        assert!(!a.advance(13.0));
        assert_eq!(a.phase, Phase::Running);
    }

    #[test]
    fn cli_parsing() {
        let p = |v: &[&str]| Cli::parse(v.iter().map(|s| s.to_string()));
        assert_eq!(p(&[]).unwrap(), Cli::default());
        assert!(p(&["--demo"]).unwrap().demo);
        assert!(p(&["--phone"]).unwrap().phone);
        let t = p(&["--tour", "/tmp/x"]).unwrap();
        assert!(t.demo && t.tour_dir.as_deref() == Some(std::path::Path::new("/tmp/x")));
        assert!(p(&["--tour"]).is_err());
        assert!(p(&["--nope"]).is_err());
        assert!(p(&["-h"]).unwrap().help);
    }

    #[test]
    fn startup_screen_depends_on_profile_count() {
        let db = Db::open_in_memory().unwrap();
        let app = VocalForgeApp::with_db(Some(db), "m".into(), None);
        assert_eq!(app.screen, Screen::Welcome, "no profiles: onboarding");
        let app = app_with_user();
        assert_eq!(app.screen, Screen::Home);
        assert!(app.current_user.is_some() && app.session_id.is_some());
        // Two profiles: ask who is practising.
        let db = Db::open_in_memory().unwrap();
        for n in ["A", "B"] {
            db.create_user(&UserInput {
                name: n.into(),
                ..Default::default()
            })
            .unwrap();
        }
        let app = VocalForgeApp::with_db(Some(db), "m".into(), None);
        assert_eq!(app.screen, Screen::Welcome);
        assert!(app.current_user.is_none());
    }

    #[test]
    fn hum_attempt_runs_scores_saves_and_updates_home_data() {
        let mut app = app_with_user();
        app.set_screen(Screen::Exercise(ExerciseKind::Humming));
        let hz = midi_to_hz(app.hum.target_midi as f32);
        let t = feed(&mut app, 0.0, 0.5, |t| Frame::unvoiced(t, -70.0));
        app.start_hum();
        assert_eq!(app.hum.att.phase, Phase::CountIn);
        // Frames during the count-in are not recorded.
        let t = feed(&mut app, t, COUNT_IN_SECS + 0.05, |t| {
            Frame::voiced(t, hz, -25.0)
        });
        assert_eq!(app.hum.att.phase, Phase::Running);
        assert!(
            app.hum.frames.len() < 10,
            "only the post-count-in tail: {}",
            app.hum.frames.len()
        );
        let secs = app.hum.secs;
        feed(&mut app, t, secs + 0.1, |t| Frame::voiced(t, hz, -25.0));
        assert_eq!(app.hum.att.phase, Phase::Done);
        let r = app.hum.result.as_ref().expect("scored");
        assert!(
            r.overall_score > 80.0,
            "steady hum on target: {}",
            r.overall_score
        );
        assert!(app.hum.att.saved_id.is_some() && app.hum.att.message.is_none());
        let d = app.home_data().unwrap();
        assert_eq!(d.done_today, ["humming"]);
        assert_eq!(d.streaks.current, 1);
        assert!(d.best["humming"] > 80.0);
    }

    #[derive(Clone, Default)]
    struct QueuedInput(std::rc::Rc<std::cell::RefCell<Vec<f32>>>);

    impl InputSource for QueuedInput {
        fn drain_into(&self, out: &mut Vec<f32>) {
            out.append(&mut self.0.borrow_mut());
        }
        fn sample_rate(&self) -> u32 {
            16_000
        }
        fn label(&self) -> String {
            "queued test input".into()
        }
    }

    /// Run one timed attempt through the real audio pump, delivering the same
    /// synthetic audio in batches of the given number of samples.
    fn run_batched(screen: Screen, batch: usize) -> VocalForgeApp {
        const SR: usize = 16_000;
        let mut app = app_with_user();
        let input = QueuedInput::default();
        app.input = Some(Box::new(input.clone()));
        app.set_screen(screen);
        let pump = |app: &mut VocalForgeApp, samples: &[f32]| {
            input.0.borrow_mut().extend_from_slice(samples);
            app.pump_audio();
        };
        let prime = SR / 5;
        pump(&mut app, &vec![0.0; prime]);
        let (start, secs, hz) = match screen {
            Screen::Exercise(ExerciseKind::Humming) => {
                app.hum.secs = 3.0;
                app.start_hum();
                (
                    app.hum.att.t_start,
                    app.hum.secs,
                    midi_to_hz(app.hum.target_midi as f32),
                )
            }
            Screen::Exercise(ExerciseKind::Crescendo) => {
                app.crescendo.secs = 3.0;
                app.start_crescendo();
                (
                    app.crescendo.att.t_start,
                    app.crescendo.secs,
                    midi_to_hz(app.crescendo.target_midi as f32),
                )
            }
            Screen::Exercise(ExerciseKind::LipTrill) => {
                app.start_trill();
                (
                    app.trill.att.t_start,
                    CONTOURS[app.trill.contour].secs,
                    midi_to_hz(app.trill.start_midi as f32),
                )
            }
            Screen::Exercise(ExerciseKind::Breathing) => {
                app.breath.plan = BreathingPlan {
                    inhale_secs: 0.5,
                    hold_secs: 0.0,
                    exhale_secs: 1.5,
                    cycles: 1,
                };
                app.start_breathing();
                (app.breath.att.t_start, app.breath.plan.total_secs(), 220.0)
            }
            Screen::Settings => {
                app.start_calibration();
                (app.calib.att.t_start, CALIB_SECS, 220.0)
            }
            _ => unreachable!(),
        };
        let total = ((start + secs + 0.8) * SR as f32) as usize - prime;
        let mut phase = 0.0f32;
        let audio: Vec<f32> = (0..total)
            .map(|i| {
                let rel = (prime + i) as f32 / SR as f32 - start;
                let inside = (0.0..secs).contains(&rel);
                // On target while the attempt runs; a wrong, loud note outside it.
                let (f, amp) = if screen == Screen::Settings {
                    if inside { (hz, 0.001) } else { (hz, 0.3) }
                } else if inside {
                    let f = if screen == Screen::Exercise(ExerciseKind::LipTrill) {
                        CONTOURS[0].hz_at(hz, rel / secs)
                    } else {
                        hz
                    };
                    (f, 0.05 + 0.2 * rel / secs)
                } else {
                    (hz * 1.5, 0.4)
                };
                phase = (phase + f / SR as f32).fract();
                amp * (std::f32::consts::TAU * phase).sin()
            })
            .collect();
        for chunk in audio.chunks(batch) {
            pump(&mut app, chunk);
        }
        app
    }

    #[test]
    fn timed_attempts_record_the_same_audio_however_it_is_batched() {
        for screen in [
            Screen::Exercise(ExerciseKind::Humming),
            Screen::Exercise(ExerciseKind::Crescendo),
            Screen::Exercise(ExerciseKind::LipTrill),
            Screen::Exercise(ExerciseKind::Breathing),
            Screen::Settings,
        ] {
            let recorded = |app: &VocalForgeApp| -> (Vec<Frame>, Phase, f32, f32) {
                let (frames, att, secs) = match screen {
                    Screen::Exercise(ExerciseKind::Humming) => {
                        (app.hum.frames.clone(), &app.hum.att, app.hum.secs)
                    }
                    Screen::Exercise(ExerciseKind::Crescendo) => (
                        app.crescendo.frames.clone(),
                        &app.crescendo.att,
                        app.crescendo.secs,
                    ),
                    Screen::Exercise(ExerciseKind::LipTrill) => {
                        (app.trill.frames.clone(), &app.trill.att, CONTOURS[0].secs)
                    }
                    Screen::Exercise(ExerciseKind::Breathing) => (
                        app.breath.exhales.concat(),
                        &app.breath.att,
                        app.breath.plan.total_secs(),
                    ),
                    Screen::Settings => (app.calib.frames.clone(), &app.calib.att, CALIB_SECS),
                    _ => unreachable!(),
                };
                (frames, att.phase, att.t_start, secs)
            };
            let saved = |app: &VocalForgeApp| {
                let db = app.db.as_ref().unwrap();
                db.recent_results(app.current_user.unwrap(), 10)
                    .unwrap()
                    .into_iter()
                    .map(|r| (r.completed, r.metrics))
                    .collect::<Vec<_>>()
            };
            // One hop at 16 kHz is 170 samples.
            let reference = run_batched(screen, 170);
            let (expected, phase, start, secs) = recorded(&reference);
            assert_eq!(phase, Phase::Done, "{screen:?}");
            assert!(!expected.is_empty(), "{screen:?}");
            for f in &expected {
                let rel = if screen == Screen::Exercise(ExerciseKind::LipTrill) {
                    f.t
                } else {
                    f.t - start
                };
                assert!(rel >= 0.0 && rel < secs + 0.02, "{screen:?}: {rel}");
            }
            if screen == Screen::Settings {
                assert!(reference.calib.result.is_some());
            } else {
                assert_eq!(saved(&reference).len(), 1, "{screen:?}");
            }
            for batch in [511, 9_600] {
                let app = run_batched(screen, batch);
                let (actual, phase, _, _) = recorded(&app);
                assert_eq!(phase, Phase::Done, "{screen:?}, batch {batch}");
                assert_eq!(
                    actual.len(),
                    expected.len(),
                    "{screen:?}, batch {batch}: recorded frame count"
                );
                let diff = actual.iter().zip(&expected).position(|(a, b)| a != b);
                assert_eq!(
                    diff,
                    None,
                    "{screen:?}, batch {batch}: first differing frame (actual {:?}, expected {:?})",
                    diff.map(|i| actual[i]),
                    diff.map(|i| expected[i])
                );
                assert_eq!(saved(&app), saved(&reference), "{screen:?}, batch {batch}");
                assert_eq!(
                    app.calib.result, reference.calib.result,
                    "{screen:?}, batch {batch}"
                );
            }
        }
    }

    #[test]
    fn pitch_match_round_records_the_same_outcome_however_audio_is_batched() {
        const SR: usize = 16_000;
        let run_round = |batch: usize, sing_after_deadline: bool| -> VocalForgeApp {
            let mut app = app_with_user();
            let input = QueuedInput::default();
            app.input = Some(Box::new(input.clone()));
            app.set_screen(Screen::Exercise(ExerciseKind::PitchMatch));
            let pump = |app: &mut VocalForgeApp, samples: &[f32]| {
                input.0.borrow_mut().extend_from_slice(samples);
                app.pump_audio();
            };
            // Prime the audio clock and start a 2-round game.
            pump(&mut app, &vec![0.0; SR / 5]);
            app.matching.rounds = 2;
            app.start_match();
            // Advance past CountIn in one pump so begin_round() starts the cue tone.
            pump(&mut app, &vec![0.0; (SR as f32 * 1.3) as usize]);
            assert_eq!(app.matching.att.phase, Phase::Running);
            assert_eq!(app.matching.step, MatchStep::Listen);
            let hz = midi_to_hz(app.matching.targets[0] as f32);
            let listen_start = app.matching.step_t;
            let sing_start = listen_start + MATCH_LISTEN_SECS;
            let sing_end = sing_start + MATCH_SING_SECS;
            // Deliver audio covering Listen, Sing, and 0.4 s past the Sing deadline.
            let total_secs = MATCH_LISTEN_SECS + MATCH_SING_SECS + 0.4;
            let total = (SR as f32 * total_secs) as usize;
            let mut phase = 0.0f32;
            let audio: Vec<f32> = (0..total)
                .map(|i| {
                    let t = listen_start + (i + 1) as f32 / SR as f32;
                    let on_pitch = if sing_after_deadline {
                        t >= sing_end + 0.02
                    } else {
                        t >= sing_start + 0.05 && t < sing_start + 0.9
                    };
                    if !on_pitch {
                        return 0.0;
                    }
                    phase = (phase + hz / SR as f32).fract();
                    0.25 * (std::f32::consts::TAU * phase).sin()
                })
                .collect();
            for chunk in audio.chunks(batch) {
                pump(&mut app, chunk);
            }
            app
        };

        // Case 1: singer hits early in Sing; outcome must match regardless of batching.
        let hit_ref = run_round(170, false);
        assert_eq!(hit_ref.matching.outcomes.len(), 1);
        assert!(hit_ref.matching.outcomes[0].hit);
        for batch in [511, 9_600] {
            let app = run_round(batch, false);
            assert_eq!(
                app.matching.outcomes, hit_ref.matching.outcomes,
                "hit batch {batch}"
            );
        }

        // Case 2: singing only after the Sing deadline must stay a miss even in a 0.6 s batch.
        let miss_ref = run_round(170, true);
        assert_eq!(miss_ref.matching.outcomes.len(), 1);
        assert!(!miss_ref.matching.outcomes[0].hit);
        for batch in [511, 9_600] {
            let app = run_round(batch, true);
            assert_eq!(
                app.matching.outcomes, miss_ref.matching.outcomes,
                "miss batch {batch}"
            );
        }
    }

    #[test]
    fn pitch_match_count_in_waits_for_pump_end_so_cue_tone_is_not_cut_short() {
        const SR: usize = 16_000;
        let mut app = app_with_user();
        let input = QueuedInput::default();
        app.input = Some(Box::new(input.clone()));
        app.set_screen(Screen::Exercise(ExerciseKind::PitchMatch));
        input.0.borrow_mut().extend(vec![0.0; SR / 5]);
        app.pump_audio();
        app.start_match();
        // A 3 s stall during CountIn must start the cue tone at the end of the pump,
        // not mid-batch where tone_until would immediately silence it.
        input.0.borrow_mut().extend(vec![0.0; SR * 3]);
        app.pump_audio();
        assert_eq!(app.matching.step, MatchStep::Listen);
        assert!(
            app.tone_until.is_some_and(|u| u > app.now()),
            "cue tone should still be scheduled after the pump: tone_until={:?}, now={}",
            app.tone_until,
            app.now()
        );
    }

    #[test]
    fn range_training_round_records_the_same_frames_however_audio_is_batched() {
        const SR: usize = 16_000;
        let run_round = |batch: usize| -> VocalForgeApp {
            let mut app = app_with_user();
            let input = QueuedInput::default();
            app.input = Some(Box::new(input.clone()));
            app.set_screen(Screen::Range);
            let pump = |app: &mut VocalForgeApp, samples: &[f32]| {
                input.0.borrow_mut().extend_from_slice(samples);
                app.pump_audio();
            };
            pump(&mut app, &vec![0.0; SR / 5]);
            app.start_range_training();
            // Do not wait on a real audio output device opening in headless tests.
            app.tone_pending = None;
            assert_eq!(app.range_training.step, crate::ui_range::RangeStep::Cue);
            let session = app.range_training.session.unwrap();
            let cue_start = app.range_training.step_t;
            let sing_start = cue_start + crate::ui_range::CUE_SECS + crate::ui_range::CUE_TAIL_SECS;
            let sing_secs = session.exercise.contour.secs + crate::range::LAG_SECS;
            let total_secs =
                crate::ui_range::CUE_SECS + crate::ui_range::CUE_TAIL_SECS + sing_secs + 0.4;
            let total = (SR as f32 * total_secs) as usize;
            let mut phase = 0.0f32;
            let audio: Vec<f32> = (0..total)
                .map(|i| {
                    let t = cue_start + (i + 1) as f32 / SR as f32;
                    let rel = t - sing_start;
                    let (hz, amp) = if rel >= 0.0 && rel <= session.exercise.contour.secs {
                        let frac = (rel / session.exercise.contour.secs).clamp(0.0, 1.0);
                        (midi_to_hz(session.target_at(frac)), 0.25)
                    } else {
                        // Loud off-pitch audio after the round must not leak into the round.
                        (midi_to_hz(80.0), 0.35)
                    };
                    phase = (phase + hz / SR as f32).fract();
                    amp * (std::f32::consts::TAU * phase).sin()
                })
                .collect();
            for chunk in audio.chunks(batch) {
                pump(&mut app, chunk);
            }
            app
        };

        let reference = run_round(170);
        assert_eq!(reference.range_training.rounds.len(), 1);
        assert_eq!(
            reference.range_training.step,
            crate::ui_range::RangeStep::Rest
        );
        assert!(!reference.range_training.frames.is_empty());
        for batch in [511, 9_600] {
            let app = run_round(batch);
            assert_eq!(
                app.range_training.rounds.len(),
                1,
                "range round count, batch {batch}"
            );
            assert_eq!(
                app.range_training.frames, reference.range_training.frames,
                "range recorded frames, batch {batch}"
            );
            assert_eq!(
                app.range_training.rounds[0].clean, reference.range_training.rounds[0].clean,
                "range clean, batch {batch}"
            );
            assert_eq!(
                app.range_training.touched, reference.range_training.touched,
                "range touched, batch {batch}"
            );
            assert_eq!(
                app.range_training.good, reference.range_training.good,
                "range good, batch {batch}"
            );
        }
    }

    #[test]
    fn a_demo_voice_run_is_saved_without_counting_for_the_singer() {
        let mut app = app_with_user();
        app.use_demo_input();
        app.set_screen(Screen::Exercise(ExerciseKind::PitchRange));
        let t = feed(&mut app, 0.0, 0.3, |t| Frame::unvoiced(t, -70.0));
        app.start_range();
        let t = feed(&mut app, t, COUNT_IN_SECS + 2.0, |t| {
            Frame::voiced(t, midi_to_hz(45.0), -20.0)
        });
        feed(&mut app, t, 2.0, |t| {
            Frame::voiced(t, midi_to_hz(77.0), -20.0)
        });
        app.finish_range();
        assert!(app.range.att.saved_id.is_some());

        let uid = app.current_user.unwrap();
        let saved = app.db.as_ref().unwrap().recent_results(uid, 10).unwrap();
        assert_eq!(saved.len(), 1, "it is still in the history list");
        assert!(saved[0].lowest_hz.is_some());
        let home = app.home_data().unwrap();
        assert_eq!(home.range, (None, None), "it is not the singer's range");
        assert_eq!(home.streaks.current, 0);
        assert!(home.done_today.is_empty());
    }

    #[test]
    fn leaving_a_screen_cancels_and_never_saves() {
        let mut app = app_with_user();
        app.set_screen(Screen::Exercise(ExerciseKind::Crescendo));
        let t = feed(&mut app, 0.0, 0.3, |t| Frame::unvoiced(t, -70.0));
        app.start_crescendo();
        feed(&mut app, t, COUNT_IN_SECS + 1.0, |t| {
            Frame::voiced(t, 220.0, -20.0)
        });
        assert!(app.crescendo.att.active());
        app.set_screen(Screen::Home);
        assert_eq!(app.crescendo.att.phase, Phase::Idle);
        assert!(app.crescendo.frames.is_empty());
        // Time passes on another screen; nothing is saved behind the user's back.
        feed(&mut app, 10.0, 12.0, |t| Frame::voiced(t, 220.0, -20.0));
        let uid = app.current_user.unwrap();
        assert!(
            app.db
                .as_ref()
                .unwrap()
                .recent_results(uid, 10)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn switching_user_resets_results_and_history_is_per_user() {
        let mut app = app_with_user();
        let ada = app.current_user.unwrap();
        let bob = app
            .db
            .as_ref()
            .unwrap()
            .create_user(&UserInput {
                name: "Bob".into(),
                voice_type: Some("Bass".into()),
                notes: None,
            })
            .unwrap()
            .id;
        app.reload_users();
        app.set_screen(Screen::Exercise(ExerciseKind::Humming));
        let hz = midi_to_hz(app.hum.target_midi as f32);
        let t = feed(&mut app, 0.0, 0.2, |t| Frame::unvoiced(t, -70.0));
        app.start_hum();
        let secs = app.hum.secs;
        feed(&mut app, t, COUNT_IN_SECS + secs + 0.3, |t| {
            Frame::voiced(t, hz, -25.0)
        });
        assert!(app.hum.result.is_some());
        app.select_user(Some(bob));
        assert!(
            app.hum.result.is_none(),
            "Ada's result must not show under Bob"
        );
        assert_eq!(app.hum.target_midi, default_target_midi(Some("Bass")));
        let db = app.db.as_ref().unwrap();
        assert_eq!(db.recent_results(ada, 10).unwrap().len(), 1);
        assert!(db.recent_results(bob, 10).unwrap().is_empty());
        assert_eq!(
            app.home_data().unwrap().streaks.current,
            0,
            "Bob has no streak"
        );
    }

    #[test]
    fn calibration_saves_per_user_and_applies_gate() {
        let mut app = app_with_user();
        app.set_screen(Screen::Settings);
        assert_eq!(app.gate_db(), DEFAULT_GATE_DB);
        let t = feed(&mut app, 0.0, 0.2, |t| Frame::unvoiced(t, -60.0));
        app.start_calibration();
        // A noisy-ish room at about -52 dBFS.
        feed(&mut app, t, 1.0 + CALIB_SECS + 0.2, |t| {
            Frame::unvoiced(t, -52.0 + ((t * 50.0).sin() * 1.5))
        });
        assert_eq!(app.calib.att.phase, Phase::Done);
        let c = app.calib.result.expect("measured");
        assert!((c.noise_floor_db + 52.0).abs() < 2.0);
        assert!(
            app.gate_db() > -50.0 && app.gate_db() < -38.0,
            "gate {}",
            app.gate_db()
        );
        let uid = app.current_user.unwrap();
        let stored = app.db.as_ref().unwrap().get_user(uid).unwrap().unwrap();
        assert!(stored.gate_db.is_some() && stored.calibrated_at.is_some());
        app.clear_calibration();
        assert_eq!(app.gate_db(), DEFAULT_GATE_DB);
        assert!(
            app.db
                .as_ref()
                .unwrap()
                .get_user(uid)
                .unwrap()
                .unwrap()
                .gate_db
                .is_none()
        );
    }

    #[test]
    fn calibrating_with_the_demo_voice_changes_no_gate() {
        for singer in [true, false] {
            let mut app = app_with_user();
            let uid = app.current_user.unwrap();
            // What the singer measured earlier with a real microphone.
            app.save_calibration(NoiseCalibration {
                noise_floor_db: -60.0,
                gate_db: -48.0,
                peak_db: -56.0,
            });
            if !singer {
                app.select_user(None);
            }
            let gate = app.gate_db();
            app.use_demo_input();
            app.set_screen(Screen::Settings);
            let t = feed(&mut app, 0.0, 0.2, |t| Frame::unvoiced(t, -70.0));
            app.start_calibration();
            feed(&mut app, t, 1.0 + CALIB_SECS + 0.2, |t| {
                Frame::unvoiced(t, -70.0)
            });

            assert!(app.calib.result.is_some(), "the measurement is still shown");
            assert_eq!(app.gate_db(), gate);
            assert_eq!(app.session_gate, None);
            let stored = app.db.as_ref().unwrap().get_user(uid).unwrap().unwrap();
            assert_eq!(stored.gate_db, Some(-48.0));
            assert!(app.calib.message.as_deref().unwrap().contains("Not saved"));
        }
    }

    #[test]
    fn calibration_without_a_user_is_session_only() {
        let db = Db::open_in_memory().unwrap();
        let mut app = VocalForgeApp::with_db(Some(db), "m".into(), None);
        app.save_calibration(NoiseCalibration {
            noise_floor_db: -60.0,
            gate_db: -48.0,
            peak_db: -56.0,
        });
        assert_eq!(app.gate_db(), -48.0);
        assert!(app.calib.message.as_deref().unwrap().contains("session"));
    }

    #[test]
    fn pitch_match_game_plays_through() {
        let mut app = app_with_user();
        app.set_screen(Screen::Exercise(ExerciseKind::PitchMatch));
        app.matching.rounds = 3;
        let t = feed(&mut app, 0.0, 0.2, |t| Frame::unvoiced(t, -70.0));
        app.start_match();
        assert_eq!(app.matching.targets.len(), 3);
        let targets = app.matching.targets.clone();
        // A singer who nails every note after a short delay in each round.
        let mut t = t;
        let mut guard = 0;
        while app.matching.att.phase != Phase::Done && guard < 5_000 {
            let round = app.matching.round.min(2);
            let hz = midi_to_hz(targets[round] as f32);
            let singing = app.matching.step == MatchStep::Sing && t - app.matching.step_t > 0.3;
            let f = if singing {
                Frame::voiced(t, hz, -22.0)
            } else {
                Frame::unvoiced(t, -70.0)
            };
            app.ingest(f);
            app.tick(t);
            t += 0.01;
            guard += 1;
        }
        assert_eq!(app.matching.att.phase, Phase::Done, "game must end");
        let r = app.matching.result.as_ref().expect("result");
        assert_eq!(r.hits, 3);
        assert!(r.overall_score > 70.0, "{}", r.overall_score);
        assert!(app.matching.att.saved_id.is_some());
    }

    #[test]
    fn replayed_reference_tone_does_not_score_as_singing() {
        let mut app = app_with_user();
        app.set_screen(Screen::Exercise(ExerciseKind::PitchMatch));
        app.matching.rounds = 3;
        let mut t = feed(&mut app, 0.0, 0.2, |t| Frame::unvoiced(t, -70.0));
        app.start_match();
        while app.matching.step != MatchStep::Sing {
            t = feed(&mut app, t, 0.01, |t| Frame::unvoiced(t, -70.0));
        }
        let hz = midi_to_hz(app.matching.targets[0] as f32);
        t = feed(&mut app, t, 0.3, |t| Frame::unvoiced(t, -70.0));

        // "Hear it again" through speakers: the microphone picks up the exact note.
        app.replay_match_tone();
        t = feed(&mut app, t, MATCH_REPLAY_SECS, |t| {
            Frame::voiced(t, hz, -30.0)
        });
        assert_eq!(app.matching.step, MatchStep::Sing, "a speaker scored");
        assert_eq!(app.matching.status, MatchStatus::Searching);
        assert!(app.matching.outcomes.is_empty());

        // The singer then has to hold the note for the full time, and the replay
        // still counts towards how long the round took.
        t = feed(&mut app, t, 0.2, |t| Frame::unvoiced(t, -70.0));
        feed(&mut app, t, MATCH_HOLD_SECS + 0.05, |t| {
            Frame::voiced(t, hz, -22.0)
        });
        let o = app.matching.outcomes.first().expect("round scored");
        let secs = o.time_to_hit.expect("the singer locked on");
        assert!((2.1..2.4).contains(&secs), "{secs}");
    }

    #[test]
    fn silent_attempt_reports_instead_of_saving() {
        let mut app = app_with_user();
        app.set_screen(Screen::Exercise(ExerciseKind::LipTrill));
        let t = feed(&mut app, 0.0, 0.2, |t| Frame::unvoiced(t, -70.0));
        app.start_trill();
        feed(&mut app, t, COUNT_IN_SECS + 9.0, |t| {
            Frame::unvoiced(t, -70.0)
        });
        assert_eq!(app.trill.att.phase, Phase::Done);
        assert!(app.trill.result.is_none());
        assert!(app.trill.att.message.is_some() && app.trill.att.saved_id.is_none());
    }

    #[test]
    fn results_without_a_profile_explain_why_not_saved() {
        let db = Db::open_in_memory().unwrap();
        let mut app = VocalForgeApp::with_db(Some(db), "m".into(), None);
        let err = app
            .record(NewResult {
                kind: "humming".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("profile"));
    }

    #[test]
    fn trace_stays_bounded() {
        let mut app = app_with_user();
        feed(&mut app, 0.0, 40.0, |t| Frame::voiced(t, 200.0, -30.0));
        app.trim_trace(40.0);
        assert!(
            app.trace.len() < ((TRACE_SECS + 1.0) * 100.0) as usize + 300,
            "{}",
            app.trace.len()
        );
        assert!(app.trace.first().unwrap().t >= 40.0 - TRACE_SECS - 3.0);
    }

    /// Draw `screen` in a window `width` points wide and describe what does not
    /// fit: text and boxes past the right edge, and texts on top of each other.
    /// The window is tall enough to show the whole screen, because egui skips
    /// what is scrolled out of view.
    fn misfits(app: &mut VocalForgeApp, screen: Screen, width: f32) -> Vec<String> {
        use egui::epaint::Shape;
        fn walk(shape: &Shape, texts: &mut Vec<(egui::Rect, String)>, boxes: &mut Vec<f32>) {
            match shape {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts, boxes)),
                // Line by line, by its ink: the first line of a text that
                // continues a row starts part of the way along.
                Shape::Text(t) => texts.extend(t.galley.rows.iter().map(|row| {
                    let ink = row.visuals.mesh_bounds;
                    let at = t.pos.to_vec2() + row.pos.to_vec2();
                    (ink.translate(at), row.text())
                })),
                Shape::Rect(_) => boxes.push(shape.visual_bounding_rect().right()),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        app.set_screen(screen);
        let (mut texts, mut boxes) = (Vec::new(), Vec::new());
        // The first frame only measures; egui settles sizes on the next ones.
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 6000.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.window(ui));
            out.textures_delta.clear();
            texts.clear();
            boxes.clear();
            for s in &out.shapes {
                walk(&s.shape, &mut texts, &mut boxes);
            }
        }
        // One point of slack for outlines and rounding.
        let edge = width + 1.0;
        let mut found: Vec<String> = boxes
            .iter()
            .filter(|right| **right > edge)
            .map(|right| format!("a box reaches {right:.0}"))
            .collect();
        for (i, (rect, text)) in texts.iter().enumerate() {
            if rect.right() > edge {
                found.push(format!("{text:?} reaches {:.0}", rect.right()));
            }
            for (other, over) in &texts[i + 1..] {
                let shared = rect.intersect(*other);
                if shared.width() > 2.0 && shared.height() > 4.0 {
                    found.push(format!("{over:?} is drawn over {text:?}"));
                }
            }
        }
        found
    }

    #[test]
    fn everyday_screens_fit_a_phone() {
        let mut app = VocalForgeApp::with_db(Db::open_in_memory().ok(), "t".into(), None);
        let dir = std::env::temp_dir().join("vocal-forge-phone-test");
        crate::tour::prepare(&mut app, dir.clone());
        app.tour = None;
        let sam = app.users.iter().find(|u| u.name == "Sam").unwrap().id;
        let mut problems = Vec::new();
        for user in [None, Some(sam)] {
            app.select_user(user);
            for screen in [
                Screen::Welcome,
                Screen::Home,
                Screen::Profiles,
                Screen::History,
                Screen::Settings,
            ] {
                for width in [360.0, 390.0, 820.0, 1180.0] {
                    for p in misfits(&mut app, screen, width) {
                        problems.push(format!("{screen:?} at {width}, singer {user:?}: {p}"));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    /// Every exercise and every range-training exercise, at each stage of an
    /// attempt.
    #[test]
    fn exercise_screens_fit_a_phone() {
        const WIDTHS: [f32; 4] = [360.0, 390.0, 820.0, 1180.0];
        let mut problems = Vec::new();
        let mut check = |app: &mut VocalForgeApp, stage: &str| {
            for width in WIDTHS {
                let screen = app.screen;
                for p in misfits(app, screen, width) {
                    problems.push(format!("{screen:?}, {stage}, at {width}: {p}"));
                }
            }
        };
        let quiet = |t: f32| Frame::unvoiced(t, -70.0);
        // The demo voice adds its label and a note.
        let mut demo = app_with_user();
        demo.use_demo_input();
        for screen in ExerciseKind::ALL
            .map(Screen::Exercise)
            .into_iter()
            .chain([Screen::Range])
        {
            demo.set_screen(screen);
            check(&mut demo, "demo voice");
        }
        for kind in ExerciseKind::ALL {
            let mut app = app_with_user();
            app.set_screen(Screen::Exercise(kind));
            // The longest result lists: ten rounds, eight breaths.
            app.matching.rounds = 10;
            app.breath.plan.cycles = 8;
            let mut t = feed(&mut app, 0.0, 0.2, quiet);
            check(&mut app, "ready");
            app.start_current();
            t = feed(&mut app, t, 0.5, quiet);
            check(&mut app, "counting in");
            // Off the note, so that the readout is at its widest.
            let sung = |t: f32| Frame::voiced(t, 1000.0 + 9.0 * (t * 6.0).sin(), -22.0);
            t = feed(&mut app, t, COUNT_IN_SECS + 3.0, sung);
            check(&mut app, "under way");
            t = feed(&mut app, t, 4.0, sung);
            check(&mut app, "later");
            feed(&mut app, t, 200.0, sung);
            // The others end by themselves.
            if kind == ExerciseKind::PitchRange {
                app.stop_current();
            }
            check(&mut app, "finished");
        }
        for (i, exercise) in crate::range::EXERCISES.iter().enumerate() {
            let mut app = app_with_user();
            app.set_screen(Screen::Range);
            app.range_training.selected = i;
            let mut t = feed(&mut app, 0.0, 0.2, quiet);
            check(&mut app, exercise.id);
            app.start_current();
            let mut seen = RangeStep::Pick;
            while seen != RangeStep::Summary {
                let (step, began) = (app.range_training.step, app.range_training.step_t);
                if step != seen {
                    seen = step;
                    check(&mut app, &format!("{} {step:?}", exercise.id));
                }
                let session = app.range_training.session.expect("running");
                let secs = session.exercise.contour.secs;
                t = feed(&mut app, t, 0.25, |t| {
                    let along = ((t - began) / secs).clamp(0.0, 1.0);
                    Frame::voiced(t, midi_to_hz(session.target_at(along)), -22.0)
                });
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[derive(Clone)]
    struct RingInput {
        ring: std::rc::Rc<crate::ring::Ring>,
        rate: u32,
    }

    impl InputSource for RingInput {
        fn drain_into(&self, out: &mut Vec<f32>) {
            self.ring.drain_into(out);
        }
        fn sample_rate(&self) -> u32 {
            self.rate
        }
        fn label(&self) -> String {
            "ring test input".into()
        }
        fn dropped_samples(&self) -> u64 {
            self.ring.overruns()
        }
    }

    fn ring_input(rate: u32, capacity: usize) -> RingInput {
        RingInput {
            ring: std::rc::Rc::new(crate::ring::Ring::new(capacity)),
            rate,
        }
    }

    fn assert_clock(app: &VocalForgeApp, total: usize, rate: u32) {
        let hop = app.tracker.as_ref().unwrap().hop_secs();
        let expected = total as f32 / rate as f32;
        assert!(
            app.now() <= expected && expected - app.now() < hop + 0.0001,
            "clock {} should be within one hop before {expected}",
            app.now()
        );
    }

    #[test]
    fn input_overruns_keep_the_audio_clock_and_end_timed_exercises() {
        const SR: u32 = 16_000;
        // 3 s queue: the tracker also skips most of the remaining backlog.
        // 0.75 s queue: all remaining audio is analysed, as at 768 kHz.
        for capacity in [SR as usize * 3, SR as usize * 3 / 4] {
            let mut app = app_with_user();
            let input = ring_input(SR, capacity);
            app.input = Some(Box::new(input.clone()));
            app.set_screen(Screen::Exercise(ExerciseKind::Humming));
            let mut total = 0;
            let mut pump = |app: &mut VocalForgeApp, n: usize| {
                input.ring.push(std::iter::repeat_n(0.0, n));
                total += n;
                app.pump_audio();
                assert_clock(app, total, SR);
            };
            pump(&mut app, 3_207);
            app.hum.secs = 3.0;
            app.start_hum();

            // A UI stall overflows the microphone queue during the attempt.
            pump(&mut app, SR as usize * 6 + 13);
            assert!(input.ring.overruns() > 0);
            assert_eq!(app.hum.att.phase, Phase::Done, "capacity {capacity}");

            // Previous losses are counted only once; a later loss counts again.
            pump(&mut app, SR as usize / 2);
            pump(&mut app, SR as usize * 4 + 7);
            pump(&mut app, SR as usize / 2);

            // A new input starts its own clock and its own drop counter.
            app.reset_tracking();
            let fresh = ring_input(SR, SR as usize);
            app.input = Some(Box::new(fresh.clone()));
            fresh.ring.push(std::iter::repeat_n(0.0, 850));
            app.pump_audio();
            assert_clock(&app, 850, SR);
            fresh.ring.push(std::iter::repeat_n(0.0, SR as usize / 2));
            app.pump_audio();
            assert_clock(&app, 850 + SR as usize / 2, SR);
            fresh.ring.push(std::iter::repeat_n(0.0, SR as usize + 100));
            app.pump_audio();
            assert_clock(&app, 850 + SR as usize / 2 + SR as usize + 100, SR);
        }
    }

    #[test]
    fn input_overruns_do_not_join_audio_from_either_side_of_the_gap() {
        for rate in [16_000u32, 96_000] {
            let mut app = app_with_user();
            let input = ring_input(rate, rate as usize / 4);
            app.input = Some(Box::new(input.clone()));
            input.ring.push(
                (0..rate as usize / 5 + 3)
                    .map(|i| 0.3 * (std::f32::consts::TAU * 220.0 * i as f32 / rate as f32).sin()),
            );
            app.pump_audio();
            assert!(app.latest.unwrap().hz.is_some(), "rate {rate}");

            // Only silence remains after the overrun; it must not be analysed
            // together with the tone heard before the gap.
            let before = app.trace.len();
            input.ring.push(std::iter::repeat_n(0.0, rate as usize));
            app.pump_audio();
            let after = &app.trace[before..];
            assert!(!after.is_empty());
            assert!(
                after.iter().all(|f| f.hz.is_none() && f.db <= -99.0),
                "rate {rate}: {:?}",
                &after[..after.len().min(5)]
            );
        }
    }
}
