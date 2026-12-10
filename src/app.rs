//! The egui application: menu, exercises, profiles and history.

use std::collections::VecDeque;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use serde_json::json;

use crate::analysis::{CrescendoResult, Frame, RangeTracker, Tracker, analyze_crescendo};
use crate::audio::{DemoInput, InputSource, PendingMic, PendingTone, ToneOutput};
use crate::db::{Db, ExerciseResult, NewResult, User, UserInput, UserStats};
use crate::exercises::{ExerciseKind, VOICE_TYPES, default_target_midi};
use crate::notes::{NoteReading, cents_between, hz_to_midi, midi_name, midi_to_hz};

/// Seconds of pitch history shown in the live trace.
const TRACE_SECS: f32 = 8.0;
/// Lowest / highest target notes offered (C2..C6).
const TARGET_RANGE: std::ops::RangeInclusive<i32> = 36..=84;

const GOOD: Color32 = Color32::from_rgb(80, 200, 120);
const OK: Color32 = Color32::from_rgb(230, 190, 60);
const BAD: Color32 = Color32::from_rgb(230, 90, 80);
const ACCENT: Color32 = Color32::from_rgb(90, 160, 255);

/// Start the native window.
pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Vocal Forge")
            .with_inner_size([1040.0, 760.0])
            .with_min_inner_size([760.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Vocal Forge",
        options,
        Box::new(|_cc| Ok(Box::new(VocalForgeApp::new()))),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Menu,
    Exercise(ExerciseKind),
    Profiles,
    History,
}

#[derive(Default)]
struct CrescendoState {
    recording: bool,
    /// Target note (MIDI) fixed when the attempt began, so changing the picker mid-attempt can't skew the score.
    target_midi: i32,
    start_t: f32,
    duration_secs: f32,
    frames: Vec<Frame>,
    result: Option<CrescendoResult>,
    /// `Some(id)` once the current result is in the database.
    saved_id: Option<i64>,
    message: Option<String>,
}

#[derive(Default)]
struct RangeState {
    recording: bool,
    start_t: f32,
    tracker: RangeTracker,
    finished: bool,
    saved_id: Option<i64>,
    message: Option<String>,
}

#[derive(Default)]
struct ProfileForm {
    /// `None` = creating a new profile.
    editing: Option<i64>,
    name: String,
    voice_type: Option<String>,
    notes: String,
    error: Option<String>,
}

pub struct VocalForgeApp {
    db: Option<Db>,
    db_location: String,
    db_error: Option<String>,
    users: Vec<User>,
    current_user: Option<i64>,
    session_id: Option<i64>,

    screen: Screen,

    input: Option<Box<dyn InputSource>>,
    input_pending: Option<PendingMic>,
    input_message: Option<String>,
    scratch: Vec<f32>,
    stall_notice: bool,
    tracker: Option<Tracker>,
    trace: VecDeque<Frame>,
    latest: Option<Frame>,

    tone: Option<ToneOutput>,
    tone_pending: Option<PendingTone>,
    tone_message: Option<String>,
    tone_volume: f32,

    target_midi: i32,
    crescendo: CrescendoState,
    range: RangeState,

    form: ProfileForm,
    confirm_delete: Option<i64>,
    history: Option<(i64, UserStats, Vec<ExerciseResult>)>,
    status: Option<String>,
}

impl VocalForgeApp {
    pub fn new() -> Self {
        let (db, db_location, db_error) = open_db();
        let mut app = Self {
            db,
            db_location,
            db_error,
            users: Vec::new(),
            current_user: None,
            session_id: None,
            screen: Screen::Menu,
            input: None,
            input_pending: None,
            input_message: None,
            scratch: Vec::new(),
            stall_notice: false,
            tracker: None,
            trace: VecDeque::new(),
            latest: None,
            tone: None,
            tone_pending: None,
            tone_message: None,
            tone_volume: 0.25,
            target_midi: default_target_midi(None),
            crescendo: CrescendoState {
                duration_secs: 8.0,
                ..Default::default()
            },
            range: RangeState::default(),
            form: ProfileForm::default(),
            confirm_delete: None,
            history: None,
            status: None,
        };
        app.reload_users();
        let last = app
            .db
            .as_ref()
            .and_then(|db| db.last_active_user_id().ok().flatten())
            .or_else(|| (app.users.len() == 1).then(|| app.users[0].id));
        if let Some(id) = last {
            app.select_user(Some(id));
        }
        app.open_mic();
        app
    }

    // ---- data ------------------------------------------------------------

    fn reload_users(&mut self) {
        if let Some(db) = &self.db {
            match db.list_users() {
                Ok(u) => self.users = u,
                Err(e) => self.status = Some(format!("Could not load profiles: {e:#}")),
            }
        }
    }

    fn user(&self) -> Option<&User> {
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
    fn select_user(&mut self, id: Option<i64>) {
        if id == self.current_user && self.session_id.is_some() {
            return;
        }
        self.end_session();
        // A result on screen belongs to the previous singer; don't let it be saved or shown as theirs.
        self.cancel_attempts();
        self.current_user = id;
        self.history = None;
        if let (Some(db), Some(uid)) = (&self.db, id) {
            match db.start_session(uid) {
                Ok(s) => self.session_id = Some(s.id),
                Err(e) => self.status = Some(format!("Could not start a session: {e:#}")),
            }
            let vt = self.user().and_then(|u| u.voice_type.clone());
            self.target_midi = default_target_midi(vt.as_deref());
        }
    }

    fn record(&mut self, result: NewResult) -> Result<i64, String> {
        let db = self.db.as_ref().ok_or("No database available.")?;
        if self.current_user.is_none() {
            return Err("Create or pick a profile to save results.".into());
        }
        if self.session_id.is_none() {
            let uid = self.current_user.expect("checked above");
            self.session_id = Some(db.start_session(uid).map_err(|e| format!("{e:#}"))?.id);
        }
        let sid = self.session_id.expect("set above");
        let r = db
            .record_result(sid, &result)
            .map_err(|e| format!("{e:#}"))?;
        self.history = None;
        Ok(r.id)
    }

    // ---- audio -----------------------------------------------------------

    /// Begin opening the default microphone on its own thread (never blocks the UI).
    fn open_mic(&mut self) {
        self.input = None;
        self.input_message = None;
        self.stall_notice = false;
        self.input_pending = None;
        match PendingMic::start(None) {
            Ok(p) => self.input_pending = Some(p),
            Err(e) => self.input_message = Some(e),
        }
        self.reset_tracking();
    }

    fn use_demo_input(&mut self) {
        self.input_pending = None;
        self.input_message = None;
        self.input = Some(Box::new(DemoInput::start(midi_to_hz(
            self.target_midi as f32,
        ))));
        self.reset_tracking();
    }

    fn reset_tracking(&mut self) {
        self.tracker = None;
        self.trace.clear();
        self.latest = None;
        self.crescendo.recording = false;
        self.range.recording = false;
    }

    fn is_demo(&self) -> bool {
        self.input.as_ref().is_some_and(|i| i.is_demo())
    }

    /// Finish any microphone / tone output that was opening in the background.
    fn poll_devices(&mut self) {
        if let Some(p) = &mut self.input_pending
            && let Some(result) = p.poll()
        {
            self.input_pending = None;
            match result {
                Ok(m) => self.input = Some(Box::new(m)),
                Err(e) => self.input_message = Some(e),
            }
        }
        if let Some(p) = &mut self.tone_pending
            && let Some(result) = p.poll()
        {
            self.tone_pending = None;
            match result {
                Ok(t) => {
                    t.set_hz(midi_to_hz(self.target_midi as f32));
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
    fn pump_audio(&mut self) {
        self.poll_devices();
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
        input.set_demo_hz(midi_to_hz(self.target_midi as f32));
        self.scratch.clear();
        input.drain_into(&mut self.scratch);
        let sr = input.sample_rate();
        if self
            .tracker
            .as_ref()
            .is_none_or(|t| t.sample_rate() != sr.max(8_000))
        {
            self.tracker = Some(Tracker::new(sr));
        }
        let samples = std::mem::take(&mut self.scratch);
        let frames = self.tracker.as_mut().expect("set above").push(&samples);
        self.scratch = samples;
        for f in frames {
            self.trace.push_back(f);
            if self.crescendo.recording {
                self.crescendo.frames.push(f);
            }
            if self.range.recording {
                self.range.tracker.push(&f);
            }
            self.latest = Some(f);
        }
        if let Some(now) = self.latest.map(|f| f.t) {
            while self.trace.front().is_some_and(|f| now - f.t > TRACE_SECS) {
                self.trace.pop_front();
            }
            if self.crescendo.recording
                && now - self.crescendo.start_t >= self.crescendo.duration_secs
            {
                self.finish_crescendo();
            }
        }
    }

    /// Navigate, abandoning any attempt in progress and silencing the tone, so
    /// nothing keeps recording (or saving) behind another screen.
    fn set_screen(&mut self, screen: Screen) {
        if screen != self.screen {
            self.cancel_attempts();
            self.set_tone(false);
            self.screen = screen;
        }
    }

    /// Drop in-flight recordings and stale results (without saving).
    fn cancel_attempts(&mut self) {
        let duration = self.crescendo.duration_secs;
        self.crescendo = CrescendoState {
            duration_secs: duration,
            ..Default::default()
        };
        self.range = RangeState::default();
    }

    fn now(&self) -> f32 {
        self.latest.map_or(0.0, |f| f.t)
    }

    fn set_tone(&mut self, on: bool) {
        let hz = midi_to_hz(self.target_midi as f32);
        if on && self.tone.is_none() && self.tone_pending.is_none() {
            self.tone_message = None;
            match PendingTone::start(None) {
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
    }

    fn tone_playing(&self) -> bool {
        self.tone.as_ref().is_some_and(|t| t.is_playing()) || self.tone_pending.is_some()
    }

    // ---- exercises -------------------------------------------------------

    fn start_crescendo(&mut self) {
        if let Some(i) = &self.input {
            i.restart_demo(self.crescendo.duration_secs);
        }
        let target_midi = self.target_midi;
        let c = &mut self.crescendo;
        c.target_midi = target_midi;
        c.recording = true;
        c.start_t = self.latest.map_or(0.0, |f| f.t);
        c.frames.clear();
        c.result = None;
        c.saved_id = None;
        c.message = None;
    }

    fn finish_crescendo(&mut self) {
        self.crescendo.recording = false;
        let target = midi_to_hz(self.target_midi as f32);
        let result =
            analyze_crescendo(&self.crescendo.frames, target, self.crescendo.duration_secs);
        self.crescendo.result = result;
        if self.crescendo.result.is_none() {
            self.crescendo.message =
                Some("No voiced sound was detected. Check the input level and try again.".into());
            return;
        }
        self.save_crescendo();
    }

    fn save_crescendo(&mut self) {
        let Some(r) = self.crescendo.result.clone() else {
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
                "planned_secs": self.crescendo.duration_secs,
                "demo_input": self.is_demo(),
                "result": r,
                "overall_score": r.overall_score,
            }),
        };
        match self.record(new) {
            Ok(id) => {
                self.crescendo.saved_id = Some(id);
                self.crescendo.message = None;
            }
            Err(e) => self.crescendo.message = Some(e),
        }
    }

    fn start_range(&mut self) {
        self.range = RangeState {
            recording: true,
            start_t: self.now(),
            ..Default::default()
        };
    }

    fn finish_range(&mut self) {
        self.range.recording = false;
        self.range.finished = true;
        if self.range.tracker.lowest_hz.is_none() {
            self.range.message = Some("No held notes detected yet; nothing to save.".into());
            return;
        }
        self.save_range();
    }

    fn save_range(&mut self) {
        let t = &self.range.tracker;
        let (Some(lo), Some(hi)) = (t.lowest_hz, t.highest_hz) else {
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
                "lowest_note": NoteReading::from_hz(lo).map(|n| n.label()),
                "highest_note": NoteReading::from_hz(hi).map(|n| n.label()),
                "span_semitones": span,
                "duration_secs": self.now() - self.range.start_t,
                "demo_input": self.is_demo(),
            }),
        };
        match self.record(new) {
            Ok(id) => {
                self.range.saved_id = Some(id);
                self.range.message = None;
            }
            Err(e) => self.range.message = Some(e),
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
    let path = match crate::db::default_db_path() {
        Ok(p) => p,
        Err(e) => {
            return match Db::open_in_memory() {
                Ok(db) => (
                    Some(db),
                    "in memory (not saved)".into(),
                    Some(format!("{e:#}; using a temporary in-memory database")),
                ),
                Err(e2) => (None, "unavailable".into(), Some(format!("{e:#}; {e2:#}"))),
            };
        }
    };
    let shown = path.display().to_string();
    match Db::open(&path) {
        Ok(db) => (Some(db), shown, None),
        Err(e) => match Db::open_in_memory() {
            Ok(db) => (
                Some(db),
                "in memory (not saved)".into(),
                Some(format!("{e:#}; using a temporary in-memory database")),
            ),
            Err(e2) => (None, "unavailable".into(), Some(format!("{e:#}; {e2:#}"))),
        },
    }
}

impl eframe::App for VocalForgeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.pump_audio();
        if self.input.is_some() || self.tone_playing() {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match self.screen {
                    Screen::Menu => self.menu(ui),
                    Screen::Exercise(k) => self.exercise(ui, k),
                    Screen::Profiles => self.profiles(ui),
                    Screen::History => self.history(ui),
                });
        });
    }
}

// ---- UI ------------------------------------------------------------------

impl VocalForgeApp {
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Vocal Forge").size(20.0).strong());
            ui.separator();
            for (label, screen) in [
                ("Exercises", Screen::Menu),
                ("Profiles", Screen::Profiles),
                ("History", Screen::History),
            ] {
                let active = match (self.screen, screen) {
                    (Screen::Exercise(_), Screen::Menu) => true,
                    (a, b) => a == b,
                };
                if ui.selectable_label(active, label).clicked() {
                    self.set_screen(screen);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let current = self
                    .user()
                    .map_or_else(|| "No profile".to_owned(), |u| u.name.clone());
                let mut pick = self.current_user;
                egui::ComboBox::from_id_salt("user-pick")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for u in &self.users {
                            ui.selectable_value(&mut pick, Some(u.id), &u.name);
                        }
                        if self.users.is_empty() {
                            ui.label("No profiles yet");
                        }
                    });
                if pick != self.current_user {
                    self.select_user(pick);
                }
                ui.label("Profile:");
            });
        });
        ui.add_space(4.0);
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            match (&self.input, &self.input_message) {
                (Some(i), None) => {
                    status_dot(ui, GOOD);
                    ui.label(i.label());
                }
                (Some(i), Some(m)) => {
                    status_dot(ui, OK);
                    ui.label(format!("{} — {m}", i.label()));
                }
                (None, Some(m)) => {
                    status_dot(ui, BAD);
                    ui.label(m);
                }
                (None, None) => {
                    status_dot(ui, BAD);
                    ui.label("No input");
                }
            }
            ui.separator();
            match &self.tone {
                Some(t) => ui.label(format!("Output: {}", t.device_name())),
                None => ui.label(match &self.tone_message {
                    Some(m) => format!("Output: {m}"),
                    None => "Output: opens on first reference tone".into(),
                }),
            };
            ui.separator();
            ui.label(format!("DB: {}", self.db_location));
            if let Some(e) = &self.db_error {
                ui.colored_label(BAD, e);
            }
            if let Some(s) = &self.status {
                ui.separator();
                ui.colored_label(OK, s);
            }
        });
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        ui.heading("Choose an exercise");
        if self.current_user.is_none() {
            ui.horizontal(|ui| {
                ui.colored_label(OK, "No profile selected — results won't be saved.");
                if ui.button("Create a profile").clicked() {
                    self.set_screen(Screen::Profiles);
                }
            });
        }
        ui.add_space(8.0);
        for kind in ExerciseKind::ALL {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(kind.title()).size(16.0).strong());
                            if kind.is_ready() {
                                ui.colored_label(GOOD, "ready");
                            } else {
                                ui.colored_label(Color32::GRAY, "coming soon");
                            }
                        });
                        ui.label(kind.summary());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if kind.is_ready() { "Start" } else { "Preview" };
                        if ui.button(label).clicked() {
                            self.set_screen(Screen::Exercise(kind));
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
    }

    fn exercise(&mut self, ui: &mut egui::Ui, kind: ExerciseKind) {
        ui.horizontal(|ui| {
            if ui.button("< Exercises").clicked() {
                self.set_screen(Screen::Menu);
            }
            ui.heading(kind.title());
        });
        ui.label(kind.summary());
        ui.add_space(6.0);
        self.input_banner(ui);
        match kind {
            ExerciseKind::Crescendo => self.crescendo_ui(ui),
            ExerciseKind::PitchRange => self.range_ui(ui),
            other => self.placeholder_ui(ui, other),
        }
    }

    fn input_banner(&mut self, ui: &mut egui::Ui) {
        if self.input_pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Opening the microphone…");
            });
            return;
        }
        if self.input.is_some() && self.input_message.is_none() {
            ui.horizontal(|ui| {
                if self.is_demo() {
                    ui.colored_label(OK, "Using the synthetic demo voice, not a microphone.");
                    if ui.button("Try microphone again").clicked() {
                        self.open_mic();
                    }
                } else if ui
                    .small_button("No sound? Use the demo voice instead")
                    .clicked()
                {
                    self.use_demo_input();
                }
            });
            return;
        }
        egui::Frame::group(ui.style())
            .fill(Color32::from_rgb(70, 40, 30))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Microphone unavailable").strong().color(BAD));
                if let Some(m) = &self.input_message {
                    ui.label(m);
                }
                ui.label(
                    "Connect a microphone and retry, or use the demo voice to see how the \
                     exercise works.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Retry microphone").clicked() {
                        self.open_mic();
                    }
                    if ui.button("Use demo input (synthetic voice)").clicked() {
                        self.use_demo_input();
                    }
                });
            });
        ui.add_space(6.0);
    }

    fn target_and_tone_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Target note:");
            if ui.small_button("−").clicked() && self.target_midi > *TARGET_RANGE.start() {
                self.target_midi -= 1;
            }
            let mut m = self.target_midi;
            egui::ComboBox::from_id_salt("target-note")
                .selected_text(midi_name(m))
                .width(70.0)
                .show_ui(ui, |ui| {
                    for n in TARGET_RANGE {
                        ui.selectable_value(&mut m, n, midi_name(n));
                    }
                });
            self.target_midi = m;
            if ui.small_button("+").clicked() && self.target_midi < *TARGET_RANGE.end() {
                self.target_midi += 1;
            }
            ui.label(format!("{:.1} Hz", midi_to_hz(self.target_midi as f32)));
            ui.separator();
            let playing = self.tone_playing();
            if ui
                .button(if playing {
                    "Stop tone"
                } else {
                    "Play reference"
                })
                .clicked()
            {
                self.set_tone(!playing);
            }
            if ui
                .add(egui::Slider::new(&mut self.tone_volume, 0.0..=0.6).text("volume"))
                .changed()
                && let Some(t) = &self.tone
            {
                t.set_volume(self.tone_volume);
            }
        });
        if let Some(t) = &self.tone {
            t.set_hz(midi_to_hz(self.target_midi as f32));
        }
        if let Some(m) = &self.tone_message {
            ui.colored_label(BAD, format!("Reference tone unavailable: {m}"));
        } else {
            ui.small("Tip: use headphones so the reference tone doesn't leak into the mic.");
        }
    }

    fn live_readout(&self, ui: &mut egui::Ui, target_midi: Option<i32>) {
        let f = self.latest;
        ui.horizontal(|ui| match f.and_then(|f| f.hz) {
            Some(hz) => {
                let n = NoteReading::from_hz(hz).expect("positive hz");
                ui.label(RichText::new(format!("{hz:6.1} Hz")).size(28.0).monospace());
                ui.label(RichText::new(&n.name).size(28.0).strong());
                ui.label(
                    RichText::new(format!("{:+.0}¢", n.cents))
                        .size(20.0)
                        .color(cents_color(n.cents)),
                );
                if let Some(t) = target_midi {
                    let off = cents_between(midi_to_hz(t as f32), hz);
                    ui.separator();
                    ui.label(
                        RichText::new(format!("vs {}: {off:+.0}¢", midi_name(t)))
                            .size(18.0)
                            .color(cents_color(off)),
                    );
                }
            }
            None => {
                ui.label(RichText::new("   —   Hz").size(28.0).monospace().weak());
                ui.label(RichText::new("(no pitch)").weak());
            }
        });
        level_meter(ui, f.map_or(-100.0, |f| f.db));
    }

    fn crescendo_ui(&mut self, ui: &mut egui::Ui) {
        self.target_and_tone_controls(ui);
        ui.add_space(6.0);
        self.live_readout(ui, Some(self.target_midi));
        let t = self.target_midi as f32;
        pitch_trace(
            ui,
            &self.trace,
            self.now(),
            t - 4.0,
            t + 4.0,
            Some(t),
            220.0,
        );
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.add_enabled(
                !self.crescendo.recording,
                egui::Slider::new(&mut self.crescendo.duration_secs, 4.0..=15.0)
                    .text("seconds")
                    .step_by(1.0),
            );
            if self.crescendo.recording {
                if ui.button("Stop").clicked() {
                    self.finish_crescendo();
                }
                let p = ((self.now() - self.crescendo.start_t) / self.crescendo.duration_secs)
                    .clamp(0.0, 1.0);
                ui.add(
                    egui::ProgressBar::new(p)
                        .desired_width(240.0)
                        .text("soft to loud"),
                );
            } else if ui
                .add_enabled(self.input.is_some(), egui::Button::new("Start crescendo"))
                .clicked()
            {
                self.start_crescendo();
            }
        });
        ui.small(
            "Start softly on an open vowel (\"ah\" or \"oo\"), keep the pitch on the target line, \
             and grow steadily louder until the bar fills.",
        );

        if self.crescendo.recording || self.crescendo.result.is_some() {
            ui.label(RichText::new("Loudness over the attempt").strong());
            loudness_trace(
                ui,
                &self.crescendo.frames,
                self.crescendo.start_t,
                self.crescendo.duration_secs,
            );
        }

        if let Some(r) = self.crescendo.result.clone() {
            ui.add_space(8.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.heading(format!("Result: {:.0} / 100", r.overall_score));
                    if r.completed {
                        ui.colored_label(GOOD, "completed");
                    } else {
                        ui.colored_label(OK, "too short to count as completed");
                    }
                });
                score_bar(ui, "Pitch stability", r.stability_score, &format!("±{:.0}¢ wobble (std dev)", r.pitch_sd_cents));
                score_bar(ui, "Held the target", r.target_score, &format!("{:.0}% of the time within ±50¢ ({:.0}% within ±25¢), mean {:.0}¢ off", r.on_target_ratio * 100.0, r.tight_ratio * 100.0, r.mean_abs_cents_off));
                score_bar(ui, "Loudness ramp", r.ramp_score, &format!("{:+.1} dB from start to end, {:+.1} dB/s, smoothness r = {:.2}", r.end_db - r.start_db, r.ramp_slope_db_per_s, r.ramp_r));
                let median = NoteReading::from_hz(r.median_hz).map(|n| n.label()).unwrap_or_default();
                ui.label(format!(
                    "Sang {median} ({:.1} Hz) for {:.1} of {:.1} s; range during attempt {:.1}–{:.1} Hz.",
                    r.median_hz, r.voiced_secs, r.duration_secs, r.lowest_hz, r.highest_hz
                ));
            });
        }
        self.save_line(ui, true);
    }

    /// Shows "saved" / error / "Save" for the current exercise result.
    fn save_line(&mut self, ui: &mut egui::Ui, crescendo: bool) {
        let (saved, message, has_result) = if crescendo {
            (
                self.crescendo.saved_id,
                self.crescendo.message.clone(),
                self.crescendo.result.is_some(),
            )
        } else {
            (
                self.range.saved_id,
                self.range.message.clone(),
                self.range.finished && self.range.tracker.lowest_hz.is_some(),
            )
        };
        let who = self.user().map(|u| u.name.clone());
        ui.horizontal(|ui| {
            if let (Some(_), Some(name)) = (saved, &who) {
                ui.colored_label(GOOD, format!("Saved to {name}'s history."));
            } else if let Some(m) = &message {
                ui.colored_label(OK, m);
            }
            if has_result && saved.is_none() && who.is_some() && ui.button("Save result").clicked()
            {
                if crescendo {
                    self.save_crescendo();
                } else {
                    self.save_range();
                }
            }
        });
    }

    fn range_ui(&mut self, ui: &mut egui::Ui) {
        self.live_readout(ui, None);
        let (lo, hi) = (self.range.tracker.lowest_hz, self.range.tracker.highest_hz);
        let mut y_lo: f32 = 40.0;
        let mut y_hi: f32 = 76.0;
        if let Some(l) = lo {
            y_lo = y_lo.min(hz_to_midi(l) - 2.0);
        }
        if let Some(h) = hi {
            y_hi = y_hi.max(hz_to_midi(h) + 2.0);
        }
        pitch_trace(ui, &self.trace, self.now(), y_lo, y_hi, None, 260.0);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if self.range.recording {
                if ui.button("Stop and save").clicked() {
                    self.finish_range();
                }
                ui.label(format!(
                    "Exploring… {:.0} s",
                    self.now() - self.range.start_t
                ));
            } else if ui
                .add_enabled(self.input.is_some(), egui::Button::new("Start exploring"))
                .clicked()
            {
                self.start_range();
            }
        });
        ui.small(
            "Glide slowly down to your lowest comfortable note and hold it, then up to your \
             highest. Don't push: comfortable means no strain.",
        );
        ui.add_space(6.0);
        egui::Grid::new("range-grid").num_columns(2).show(ui, |ui| {
            ui.label("Lowest held:");
            ui.label(RichText::new(fmt_note(lo)).size(18.0).strong());
            ui.end_row();
            ui.label("Highest held:");
            ui.label(RichText::new(fmt_note(hi)).size(18.0).strong());
            ui.end_row();
            ui.label("Span:");
            ui.label(match self.range.tracker.span_semitones() {
                Some(s) => format!("{s:.1} semitones ({:.1} octaves)", s / 12.0),
                None => "—".into(),
            });
            ui.end_row();
        });
        self.save_line(ui, false);
    }

    fn placeholder_ui(&mut self, ui: &mut egui::Ui, kind: ExerciseKind) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Coming soon").size(22.0).strong());
            ui.label("This exercise isn't scored yet. Planned for it:");
            let plan: &[&str] = match kind {
                ExerciseKind::Breathing => &[
                    "A visual pacer for inhale 4 · hold 4 · exhale 8 (adjustable).",
                    "Hissed 'sss' exhale timer driven by the mic level, with a steadiness score.",
                    "Logs the longest steady exhale per session.",
                ],
                ExerciseKind::Humming => &[
                    "Hum on a target note with the reference tone.",
                    "Resonance score from the 2–4 kHz energy ratio and harmonic-to-noise ratio.",
                    "Logs best resonance score.",
                ],
                ExerciseKind::LipTrill => &[
                    "Follow a glide curve (e.g. a fifth up and back) on the pitch trace.",
                    "Score how closely and smoothly the slide tracks the curve.",
                    "Logs the lowest and highest notes reached during slides.",
                ],
                _ => &[],
            };
            for p in plan {
                ui.label(format!("• {p}"));
            }
        });
        if kind != ExerciseKind::Breathing {
            ui.add_space(6.0);
            ui.label(RichText::new("Free practice with the live pitch tracker").strong());
            self.target_and_tone_controls(ui);
            self.live_readout(ui, Some(self.target_midi));
            let t = self.target_midi as f32;
            pitch_trace(
                ui,
                &self.trace,
                self.now(),
                t - 12.0,
                t + 12.0,
                Some(t),
                220.0,
            );
        } else {
            ui.add_space(6.0);
            ui.label(RichText::new("Live input level").strong());
            level_meter(ui, self.latest.map_or(-100.0, |f| f.db));
        }
    }

    fn profiles(&mut self, ui: &mut egui::Ui) {
        ui.heading("Profiles");
        if self.db.is_none() {
            ui.colored_label(
                BAD,
                "The database is unavailable, so profiles can't be stored.",
            );
            return;
        }
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            ui.label(RichText::new("Singers").strong());
            if self.users.is_empty() {
                ui.label("No profiles yet. Create one on the right.");
            }
            let users = self.users.clone();
            for u in &users {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let current = self.current_user == Some(u.id);
                        ui.label(RichText::new(&u.name).strong());
                        if let Some(v) = &u.voice_type {
                            ui.label(RichText::new(v).weak());
                        }
                        if current {
                            ui.colored_label(GOOD, "active");
                        }
                    });
                    if let Some(n) = &u.notes {
                        ui.label(RichText::new(n).italics());
                    }
                    ui.small(format!("since {}", fmt_ts(&u.created_at)));
                    ui.horizontal(|ui| {
                        if self.current_user != Some(u.id) && ui.button("Use").clicked() {
                            self.select_user(Some(u.id));
                        }
                        if ui.button("Edit").clicked() {
                            self.form = ProfileForm {
                                editing: Some(u.id),
                                name: u.name.clone(),
                                voice_type: u.voice_type.clone(),
                                notes: u.notes.clone().unwrap_or_default(),
                                error: None,
                            };
                        }
                        if self.confirm_delete == Some(u.id) {
                            ui.colored_label(BAD, "Delete profile and all history?");
                            if ui.button("Yes, delete").clicked() {
                                self.delete_user(u.id);
                            }
                            if ui.button("Cancel").clicked() {
                                self.confirm_delete = None;
                            }
                        } else if ui.button("Delete").clicked() {
                            self.confirm_delete = Some(u.id);
                        }
                    });
                });
            }

            let ui = &mut cols[1];
            let editing = self.form.editing;
            ui.label(
                RichText::new(if editing.is_some() {
                    "Edit profile"
                } else {
                    "New profile"
                })
                .strong(),
            );
            egui::Grid::new("profile-form")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut self.form.name);
                    ui.end_row();
                    ui.label("Voice type");
                    egui::ComboBox::from_id_salt("voice-type")
                        .selected_text(self.form.voice_type.as_deref().unwrap_or("Not sure"))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.form.voice_type, None, "Not sure");
                            for (v, m) in VOICE_TYPES {
                                ui.selectable_value(
                                    &mut self.form.voice_type,
                                    Some(v.to_owned()),
                                    format!("{v} (targets {})", midi_name(m)),
                                );
                            }
                        });
                    ui.end_row();
                    ui.label("Notes");
                    ui.text_edit_multiline(&mut self.form.notes);
                    ui.end_row();
                });
            ui.horizontal(|ui| {
                if ui
                    .button(if editing.is_some() {
                        "Save changes"
                    } else {
                        "Create profile"
                    })
                    .clicked()
                {
                    self.submit_form();
                }
                if editing.is_some() && ui.button("Cancel").clicked() {
                    self.form = ProfileForm::default();
                }
            });
            if let Some(e) = &self.form.error {
                ui.colored_label(BAD, e);
            }
        });
    }

    fn submit_form(&mut self) {
        let Some(db) = &self.db else { return };
        let input = UserInput {
            name: self.form.name.clone(),
            voice_type: self.form.voice_type.clone(),
            notes: Some(self.form.notes.clone()),
        };
        let res = match self.form.editing {
            Some(id) => db.update_user(id, &input).map(|_| id),
            None => db.create_user(&input).map(|u| u.id),
        };
        match res {
            Ok(id) => {
                let was_new = self.form.editing.is_none();
                self.form = ProfileForm::default();
                self.reload_users();
                if was_new || self.current_user.is_none() {
                    self.select_user(Some(id));
                }
                self.history = None;
            }
            Err(e) => self.form.error = Some(format!("{e:#}")),
        }
    }

    fn delete_user(&mut self, id: i64) {
        self.confirm_delete = None;
        if self.current_user == Some(id) {
            // The session is deleted by the cascade; just forget it.
            self.session_id = None;
            self.current_user = None;
        }
        if let Some(db) = &self.db
            && let Err(e) = db.delete_user(id)
        {
            self.status = Some(format!("Delete failed: {e:#}"));
        }
        if self.form.editing == Some(id) {
            self.form = ProfileForm::default();
        }
        self.history = None;
        self.reload_users();
    }

    fn history(&mut self, ui: &mut egui::Ui) {
        ui.heading("History");
        let Some(user) = self.user().cloned() else {
            ui.label("Pick or create a profile to see its history.");
            return;
        };
        let Some(db) = &self.db else { return };
        if self.history.as_ref().is_none_or(|h| h.0 != user.id) {
            match (db.user_stats(user.id), db.recent_results(user.id, 50)) {
                (Ok(s), Ok(r)) => self.history = Some((user.id, s, r)),
                (Err(e), _) | (_, Err(e)) => {
                    ui.colored_label(BAD, format!("Could not load history: {e:#}"));
                    return;
                }
            }
        }
        let (_, stats, recent) = self.history.as_ref().expect("loaded above");
        ui.label(format!(
            "{} · {} practice {} · {} {}",
            user.name,
            stats.sessions,
            if stats.sessions == 1 {
                "session"
            } else {
                "sessions"
            },
            stats.results,
            if stats.results == 1 {
                "result"
            } else {
                "results"
            },
        ));
        ui.add_space(6.0);
        egui::Grid::new("bests").num_columns(2).show(ui, |ui| {
            ui.label("Lowest note reached:");
            ui.label(RichText::new(fmt_note(stats.best_lowest_hz.map(|h| h as f32))).strong());
            ui.end_row();
            ui.label("Highest note reached:");
            ui.label(RichText::new(fmt_note(stats.best_highest_hz.map(|h| h as f32))).strong());
            ui.end_row();
            ui.label("Best resonance score:");
            ui.label(match stats.best_resonance {
                Some(r) => format!("{r:.2}"),
                None => "— (resonance scoring not implemented yet)".into(),
            });
            ui.end_row();
        });
        ui.add_space(8.0);
        ui.label(RichText::new("By exercise").strong());
        egui::Grid::new("by-kind")
            .striped(true)
            .num_columns(4)
            .show(ui, |ui| {
                for h in ["Exercise", "Attempts", "Completed", "Last"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for k in &stats.by_kind {
                    ui.label(kind_title(&k.kind));
                    ui.label(k.attempts.to_string());
                    ui.label(k.completed.to_string());
                    ui.label(fmt_ts(&k.last_at));
                    ui.end_row();
                }
            });
        ui.add_space(8.0);
        ui.label(RichText::new("Recent results").strong());
        egui::Grid::new("recent")
            .striped(true)
            .num_columns(5)
            .show(ui, |ui| {
                for h in ["When", "Exercise", "Low", "High", "Score / done"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for r in recent {
                    ui.label(fmt_ts(&r.created_at));
                    ui.label(kind_title(&r.kind));
                    ui.label(fmt_note(r.lowest_hz.map(|h| h as f32)));
                    ui.label(fmt_note(r.highest_hz.map(|h| h as f32)));
                    let score = r.metrics.get("overall_score").and_then(|v| v.as_f64());
                    ui.label(format!(
                        "{}{}",
                        score.map_or(String::new(), |s| format!("{s:.0} · ")),
                        if r.completed { "done" } else { "—" }
                    ));
                    ui.end_row();
                }
            });
    }
}

// ---- small widgets & formatting ---------------------------------------------

fn kind_title(id: &str) -> String {
    ExerciseKind::from_id(id).map_or_else(|| id.to_owned(), |k| k.title().to_owned())
}

fn fmt_note(hz: Option<f32>) -> String {
    match hz.and_then(|h| NoteReading::from_hz(h).map(|n| (h, n))) {
        Some((h, n)) => format!("{} ({h:.1} Hz)", n.label()),
        None => "—".into(),
    }
}

/// `2026-12-09T23:57:01.123Z` → `2026-12-09 23:57 UTC`.
fn fmt_ts(ts: &str) -> String {
    match ts.get(..16) {
        Some(head) => format!("{} UTC", head.replacen('T', " ", 1)),
        None => ts.to_owned(),
    }
}

fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (resp, painter) = ui.allocate_painter(Vec2::splat(12.0), Sense::hover());
    painter.circle_filled(resp.rect.center(), 5.0, color);
}

fn cents_color(c: f32) -> Color32 {
    match c.abs() {
        x if x <= 15.0 => GOOD,
        x if x <= 35.0 => OK,
        _ => BAD,
    }
}

fn score_bar(ui: &mut egui::Ui, label: &str, score: f32, detail: &str) {
    ui.horizontal(|ui| {
        ui.add_sized([130.0, 18.0], egui::Label::new(label));
        let color = if score >= 70.0 {
            GOOD
        } else if score >= 40.0 {
            OK
        } else {
            BAD
        };
        ui.add(
            egui::ProgressBar::new(score / 100.0)
                .desired_width(200.0)
                .fill(color)
                .text(format!("{score:.0}")),
        );
        ui.label(RichText::new(detail).weak());
    });
}

/// Horizontal dBFS meter from -60 to 0 dB.
fn level_meter(ui: &mut egui::Ui, db: f32) {
    ui.horizontal(|ui| {
        ui.label("Level");
        let width = (ui.available_width() - 90.0).max(120.0);
        let (resp, painter) = ui.allocate_painter(Vec2::new(width, 16.0), Sense::hover());
        let rect = resp.rect;
        painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
        let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let color = if db > -6.0 {
            BAD
        } else if db > -18.0 {
            OK
        } else {
            GOOD
        };
        let mut fill = rect;
        fill.set_width(rect.width() * frac);
        painter.rect_filled(fill, 3.0, color);
        for mark in [-48.0, -36.0, -24.0, -12.0] {
            let x = rect.left() + rect.width() * (mark + 60.0) / 60.0;
            painter.vline(
                x,
                rect.y_range(),
                Stroke::new(1.0, Color32::from_black_alpha(120)),
            );
        }
        painter.rect_stroke(
            rect,
            3.0,
            Stroke::new(1.0, Color32::GRAY),
            StrokeKind::Inside,
        );
        ui.label(if db <= -99.0 {
            "  —  dB".to_owned()
        } else {
            format!("{db:5.1} dB")
        });
    });
}

/// Scrolling pitch trace: y axis in MIDI note numbers, newest at the right.
fn pitch_trace(
    ui: &mut egui::Ui,
    trace: &VecDeque<Frame>,
    now: f32,
    y_lo: f32,
    y_hi: f32,
    target: Option<f32>,
    height: f32,
) {
    let (resp, painter) =
        ui.allocate_painter(Vec2::new(ui.available_width(), height), Sense::hover());
    let rect = resp.rect;
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let plot = Rect::from_min_max(
        rect.min + Vec2::new(44.0, 4.0),
        rect.max - Vec2::new(6.0, 4.0),
    );
    let y_of = |m: f32| plot.bottom() - (m - y_lo) / (y_hi - y_lo) * plot.height();
    let x_of = |t: f32| plot.right() - (now - t) / TRACE_SECS * plot.width();

    let label_color = ui.visuals().weak_text_color();
    let span = y_hi - y_lo;
    let step = if span > 30.0 {
        12
    } else if span > 14.0 {
        2
    } else {
        1
    };
    for m in (y_lo.ceil() as i32)..=(y_hi.floor() as i32) {
        let natural = !matches!(m.rem_euclid(12), 1 | 3 | 6 | 8 | 10);
        let y = y_of(m as f32);
        let c = if m.rem_euclid(12) == 0 { 50 } else { 28 };
        painter.hline(
            plot.x_range(),
            y,
            Stroke::new(1.0, Color32::from_white_alpha(c)),
        );
        let labelled = if step == 12 {
            m.rem_euclid(12) == 0
        } else {
            natural && m % step == 0 || step == 1 && natural
        };
        if labelled {
            painter.text(
                Pos2::new(rect.left() + 4.0, y),
                Align2::LEFT_CENTER,
                midi_name(m),
                FontId::monospace(11.0),
                label_color,
            );
        }
    }
    if let Some(t) = target {
        let band = |c: f32| {
            Rect::from_x_y_ranges(plot.x_range(), y_of(t + c / 100.0)..=y_of(t - c / 100.0))
        };
        painter.rect_filled(
            band(50.0),
            0.0,
            Color32::from_rgba_unmultiplied(80, 200, 120, 22),
        );
        painter.rect_filled(
            band(25.0),
            0.0,
            Color32::from_rgba_unmultiplied(80, 200, 120, 30),
        );
        painter.hline(plot.x_range(), y_of(t), Stroke::new(1.5, GOOD));
    }

    let mut seg: Vec<Pos2> = Vec::new();
    let mut prev_m: Option<f32> = None;
    let flush = |seg: &mut Vec<Pos2>| {
        if seg.len() > 1 {
            painter.line(std::mem::take(seg), Stroke::new(2.0, ACCENT));
        } else {
            seg.clear();
        }
    };
    for f in trace {
        match f.hz {
            Some(hz) => {
                let m = hz_to_midi(hz);
                if prev_m.is_some_and(|p| (p - m).abs() > 2.5) {
                    flush(&mut seg);
                }
                prev_m = Some(m);
                let y = y_of(m.clamp(y_lo, y_hi));
                seg.push(Pos2::new(x_of(f.t), y));
            }
            None => {
                prev_m = None;
                flush(&mut seg);
            }
        }
    }
    flush(&mut seg);
    if let Some(f) = trace.back()
        && let Some(hz) = f.hz
    {
        let p = Pos2::new(x_of(f.t), y_of(hz_to_midi(hz).clamp(y_lo, y_hi)));
        painter.circle_filled(p, 4.0, ACCENT);
    }
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, Color32::GRAY),
        StrokeKind::Inside,
    );
}

/// dB-over-time plot for the crescendo attempt (x = 0..duration).
fn loudness_trace(ui: &mut egui::Ui, frames: &[Frame], start_t: f32, duration: f32) {
    let (resp, painter) =
        ui.allocate_painter(Vec2::new(ui.available_width(), 90.0), Sense::hover());
    let rect = resp.rect;
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let plot = rect.shrink(4.0);
    let (lo, hi) = (-60.0f32, 0.0f32);
    let y_of = |db: f32| plot.bottom() - (db.clamp(lo, hi) - lo) / (hi - lo) * plot.height();
    for db in [-48.0, -36.0, -24.0, -12.0] {
        painter.hline(
            plot.x_range(),
            y_of(db),
            Stroke::new(1.0, Color32::from_white_alpha(25)),
        );
        painter.text(
            Pos2::new(plot.left() + 2.0, y_of(db)),
            Align2::LEFT_BOTTOM,
            format!("{db:.0} dB"),
            FontId::monospace(10.0),
            ui.visuals().weak_text_color(),
        );
    }
    let pts: Vec<Pos2> = frames
        .iter()
        .filter(|f| f.hz.is_some())
        .map(|f| {
            Pos2::new(
                plot.left() + ((f.t - start_t) / duration).clamp(0.0, 1.0) * plot.width(),
                y_of(f.db),
            )
        })
        .collect();
    if pts.len() > 1 {
        painter.line(pts, Stroke::new(2.0, OK));
    }
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, Color32::GRAY),
        StrokeKind::Inside,
    );
}
