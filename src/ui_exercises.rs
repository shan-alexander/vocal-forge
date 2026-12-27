//! One screen per exercise, all built from the same few parts: a header, the live
//! pitch scope, controls, and a result card.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Vec2,
};

use crate::analysis::Frame;
use crate::app::{
    Attempt, COUNT_IN_SECS, MATCH_TOLERANCE_CENTS, MatchStep, Phase, Screen, TARGET_RANGE,
    VocalForgeApp,
};
use crate::exercises::ExerciseKind;
use crate::notes::{NoteReading, cents_between, hz_to_midi, midi_name, midi_to_hz};
use crate::scope::{self, Lock, Scope};
use crate::scoring::{BreathPhase, CONTOURS, MatchStatus};
use crate::theme::{self, TEXT_DIM, dim, display, section};

/// What the user did with a run/stop button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    None,
    Start,
    Stop,
}

/// Target-note spinner: `−`, a drop-down, `+`.
fn note_picker(ui: &mut egui::Ui, salt: &str, midi: &mut i32, enabled: bool) {
    ui.add_enabled_ui(enabled, |ui| {
        if ui.small_button("−").clicked() && *midi > *TARGET_RANGE.start() {
            *midi -= 1;
        }
        egui::ComboBox::from_id_salt(salt)
            .selected_text(midi_name(*midi))
            .width(76.0)
            .show_ui(ui, |ui| {
                for n in TARGET_RANGE {
                    ui.selectable_value(midi, n, midi_name(n));
                }
            });
        if ui.small_button("+").clicked() && *midi < *TARGET_RANGE.end() {
            *midi += 1;
        }
    });
}

/// Groups of controls: all in one row when at least `one_row_from` points are free,
/// otherwise a row for each group. egui's own wrapping cannot do this, because it
/// does not know how wide a slider or a drop-down will be before it is drawn.
///
/// `add` is called once for each group, with 0, 1 and so on.
pub(crate) fn control_rows(
    ui: &mut egui::Ui,
    one_row_from: f32,
    groups: usize,
    mut add: impl FnMut(&mut egui::Ui, usize),
) {
    if ui.available_width() < one_row_from {
        for group in 0..groups {
            ui.horizontal(|ui| {
                // The widest group just fits the narrowest phone.
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().slider_width = 90.0;
                add(ui, group);
            });
        }
    } else {
        ui.horizontal(|ui| (0..groups).for_each(|group| add(ui, group)));
    }
}

/// A labelled score bar that fills smoothly. On a phone the bar goes below its
/// label.
fn score_bar(ui: &mut egui::Ui, id: &str, label: &str, score: f32, detail: &str) {
    let phone = theme::is_phone(ui);
    if phone {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(label).color(TEXT_DIM));
            ui.label(RichText::new(detail).small().color(TEXT_DIM));
        });
    }
    ui.horizontal(|ui| {
        let w = if phone {
            ui.available_width() - 44.0
        } else {
            ui.add_sized(
                [128.0, 20.0],
                egui::Label::new(RichText::new(label).color(TEXT_DIM)),
            );
            (ui.available_width() - 200.0).clamp(80.0, 300.0)
        };
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 12.0), Sense::hover());
        let shown =
            ui.ctx()
                .animate_value_with_time(egui::Id::unique(("bar", id, label)), score, 0.8);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::STROKE);
        let fill = Rect::from_min_size(
            rect.min,
            Vec2::new(
                rect.width() * (shown / 100.0).clamp(0.0, 1.0),
                rect.height(),
            ),
        );
        ui.painter()
            .rect_filled(fill, CornerRadius::same(6), theme::score_color(shown));
        ui.label(RichText::new(format!("{score:.0}")).strong());
        if !phone && !detail.is_empty() {
            ui.label(RichText::new(detail).small().color(TEXT_DIM));
        }
    });
}

/// Large "3, 2, 1" over `rect` while an attempt counts in.
fn countdown_overlay(ui: &egui::Ui, rect: Rect, att: &Attempt, now: f32, text: &str) {
    if att.phase != Phase::CountIn {
        return;
    }
    let left = (att.t_start - now).max(0.0);
    let n = left.ceil().max(1.0) as i32;
    let frac = 1.0 - (left - left.floor());
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect,
        CornerRadius::same(14),
        theme::alpha(Color32::BLACK, 120),
    );
    let r = 52.0 + 10.0 * (1.0 - frac);
    p.circle_filled(rect.center(), r, theme::alpha(theme::ACCENT, 50));
    p.circle_stroke(rect.center(), r, Stroke::new(3.0, theme::ACCENT));
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        n.to_string(),
        FontId::proportional(64.0),
        theme::TEXT,
    );
    p.text(
        rect.center() + Vec2::new(0.0, r + 26.0),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(18.0),
        theme::TEXT,
    );
}

/// "Saved to history" / error line under a result.
/// Says what the demo voice's results are worth, before anyone sings along.
pub(crate) fn demo_note(ui: &mut egui::Ui) {
    ui.label(dim("Demo voice: kept in History, not counted as progress."));
}

fn saved_line(ui: &mut egui::Ui, att: &Attempt) {
    match (&att.saved_id, &att.message) {
        (Some(_), _) => {
            ui.label(
                RichText::new("Saved to your history")
                    .small()
                    .color(theme::GREEN),
            );
        }
        (None, Some(m)) => {
            ui.label(RichText::new(m).color(theme::GOLD));
        }
        _ => {}
    }
}

impl VocalForgeApp {
    pub(crate) fn exercise(&mut self, ui: &mut egui::Ui, kind: ExerciseKind) {
        self.exercise_head(ui, kind.title(), None);
        ui.label(dim(kind.summary()));
        if self.is_demo() {
            demo_note(ui);
        }
        if self.current_user.is_none() {
            ui.label(
                RichText::new("No singer selected: results won't be saved.").color(theme::GOLD),
            );
        }
        ui.add_space(4.0);
        if self.input_pending.is_some() || self.input.is_none() || self.input_message.is_some() {
            self.input_status(ui);
        }
        match kind {
            ExerciseKind::Crescendo => self.crescendo_ui(ui),
            ExerciseKind::Humming => self.hum_ui(ui),
            ExerciseKind::LipTrill => self.trill_ui(ui),
            ExerciseKind::Breathing => self.breath_ui(ui),
            ExerciseKind::PitchRange => self.range_ui(ui),
            ExerciseKind::PitchMatch => self.match_ui(ui),
        }
        ui.add_space(24.0);
    }

    /// The way back, the title and what else to say beside it. On a phone the
    /// title has its own line, because the longest ones fill it.
    pub(crate) fn exercise_head(&mut self, ui: &mut egui::Ui, title: &str, note: Option<String>) {
        let phone = theme::is_phone(ui);
        ui.horizontal(|ui| {
            if theme::quiet_button(ui, "‹  Home").clicked() {
                self.set_screen(if self.current_user.is_some() {
                    Screen::Home
                } else {
                    Screen::Welcome
                });
            }
            if !phone {
                ui.label(display(title, 28.0));
            }
            if self.is_demo() {
                theme::chip(ui, "demo voice", theme::GOLD);
            }
            if let Some(note) = note {
                ui.add(egui::Label::new(dim(note)).truncate());
            }
        });
        if phone {
            ui.label(display(title, 24.0));
        }
    }

    /// The big start / stop button for an attempt.
    fn run_button(&self, ui: &mut egui::Ui, phase: Phase, start_label: &str) -> Run {
        match phase {
            Phase::CountIn | Phase::Running => {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Stop").strong())
                            .min_size(Vec2::new(110.0, 38.0)),
                    )
                    .clicked()
                {
                    return Run::Stop;
                }
            }
            _ => {
                let label = if phase == Phase::Done {
                    "Try again"
                } else {
                    start_label
                };
                let b = ui.add_enabled(
                    self.can_start(),
                    egui::Button::new(
                        RichText::new(label)
                            .strong()
                            .size(16.0)
                            .color(Color32::from_rgb(0x10, 0x10, 0x28)),
                    )
                    .fill(theme::ACCENT)
                    .min_size(Vec2::new(140.0, 38.0)),
                );
                if b.clicked() {
                    return Run::Start;
                }
                if !self.can_start() {
                    b.on_disabled_hover_text("Waiting for audio from the microphone");
                }
            }
        }
        Run::None
    }

    /// Reference-tone button, set apart from anything before it in its row.
    fn tone_button(&mut self, ui: &mut egui::Ui, hz: f32) {
        if ui.min_rect().width() > 0.0 {
            ui.separator();
        }
        let playing = self.tone_playing();
        if theme::quiet_button(
            ui,
            if playing {
                "Stop tone"
            } else {
                "Play reference"
            },
        )
        .clicked()
        {
            self.set_tone(!playing, hz);
        } else if playing {
            self.set_tone(true, hz);
        }
    }

    fn tone_volume(&mut self, ui: &mut egui::Ui) {
        if ui
            .add(egui::Slider::new(&mut self.tone_volume, 0.0..=0.6).text("volume"))
            .changed()
            && let Some(t) = &self.tone
        {
            t.set_volume(self.tone_volume);
        }
    }

    fn tone_note(&self, ui: &mut egui::Ui) {
        if let Some(m) = &self.tone_message {
            ui.colored_label(theme::CORAL, format!("Reference tone unavailable: {m}"));
        }
    }

    /// Big note name, cents, and loudness for the current frame.
    fn live_readout(&self, ui: &mut egui::Ui, target_midi: Option<f32>) {
        let f = self.latest;
        let hz = f.and_then(|f| f.hz);
        // Beside the note, or on a phone below it.
        let distance = |ui: &mut egui::Ui, target: f32, hz: f32| {
            let off = cents_between(midi_to_hz(target), hz);
            let name = midi_name(target.round() as i32);
            ui.label(
                RichText::new(format!("{off:+.0}¢ from {name}"))
                    .size(17.0)
                    .color(theme::cents_color(off)),
            );
        };
        let phone = theme::is_phone(ui);
        ui.horizontal(|ui| match hz {
            Some(hz) => {
                let n = NoteReading::from_hz(hz);
                let (name, cents) = n.map_or(("—".to_owned(), 0.0), |n| (n.name, n.cents));
                ui.label(RichText::new(name).size(34.0).strong());
                ui.label(
                    RichText::new(format!("{cents:+.0}¢"))
                        .size(20.0)
                        .color(theme::cents_color(cents)),
                );
                ui.label(
                    RichText::new(format!("{hz:.1} Hz"))
                        .monospace()
                        .color(TEXT_DIM),
                );
                if let Some(t) = target_midi.filter(|_| !phone) {
                    ui.separator();
                    distance(ui, t, hz);
                }
            }
            None => {
                ui.label(RichText::new("—").size(34.0).strong().color(TEXT_DIM));
                ui.label(dim("sing or hum to see your pitch"));
            }
        });
        if let Some(t) = target_midi.filter(|_| phone) {
            match hz {
                Some(hz) => distance(ui, t, hz),
                // Keep the line, so that what is below stays put between notes.
                None => drop(ui.label(RichText::new(" ").size(17.0))),
            }
        }
        scope::level_meter(ui, f.map_or(-100.0, |f| f.db), Some(self.gate_db()), 220.0);
    }

    /// How near the singer is to `target_midi` right now.
    fn near_lock(&self, target_midi: f32, tol_cents: f32) -> Lock {
        match self.latest.and_then(|f| f.hz) {
            Some(hz) if (hz_to_midi(hz) - target_midi).abs() * 100.0 <= tol_cents => {
                Lock::Holding(0.7)
            }
            _ => Lock::None,
        }
    }

    fn result_head(&self, ui: &mut egui::Ui, id: &str, score: f32, headline: &str, sub: &str) {
        ui.horizontal(|ui| {
            theme::score_ring(ui, id, score, 96.0);
            ui.vertical(|ui| {
                ui.add_space(14.0);
                ui.label(RichText::new(headline).size(24.0).strong());
                ui.label(dim(sub));
            });
        });
    }

    // ---- crescendo -----------------------------------------------------------------------

    fn crescendo_ui(&mut self, ui: &mut egui::Ui) {
        let phase = self.crescendo.att.phase;
        let idle = !self.crescendo.att.active();
        let hz = midi_to_hz(self.crescendo.target_midi as f32);
        control_rows(ui, 840.0, 3, |ui, group| match group {
            0 => {
                ui.label("Target note");
                note_picker(ui, "cresc-note", &mut self.crescendo.target_midi, idle);
                ui.label(dim(format!("{hz:.1} Hz")));
            }
            1 => self.tone_button(ui, hz),
            _ => self.tone_volume(ui),
        });
        self.tone_note(ui);
        control_rows(ui, 480.0, 2, |ui, group| {
            if group == 0 {
                ui.add_enabled(
                    idle,
                    egui::Slider::new(&mut self.crescendo.secs, 4.0..=15.0)
                        .text("seconds")
                        .integer(),
                );
                return;
            }
            match self.run_button(ui, phase, "Start crescendo") {
                Run::Start => self.start_crescendo(),
                Run::Stop => self.stop_crescendo(),
                Run::None => {}
            }
        });
        let now = self.now();
        let target = self.crescendo.target_midi as f32;
        let lock = self.near_lock(target, 25.0);
        let mut s = Scope::new("cresc", &self.trace, now);
        s.target = Some(target);
        s.tolerance_cents = 50.0;
        s.lock = lock;
        s.fold_octaves = false;
        let rect = scope::show(ui, &s, &mut self.fx);
        countdown_overlay(
            ui,
            rect,
            &self.crescendo.att,
            now,
            "Hold the vowel and start soft",
        );
        self.live_readout(ui, Some(target));
        if self.crescendo.att.phase == Phase::Running {
            let frac = (self.crescendo.att.elapsed(now) / self.crescendo.secs).clamp(0.0, 1.0);
            ui.add(
                egui::ProgressBar::new(frac)
                    .fill(theme::GOLD)
                    .text("Swell from soft to loud")
                    .animate(true),
            );
        }
        if let Some(r) = self.crescendo.result.clone() {
            theme::card(ui, Some(theme::score_color(r.overall_score)), |ui| {
                ui.set_width(ui.available_width());
                let sub = format!(
                    "{:.0}% on target · median {}",
                    r.on_target_ratio * 100.0,
                    NoteReading::from_hz(r.median_hz).map_or("—".into(), |n| n.label())
                );
                self.result_head(
                    ui,
                    "cresc-ring",
                    r.overall_score,
                    if r.completed {
                        "Crescendo complete"
                    } else {
                        "Keep going next time"
                    },
                    &sub,
                );
                score_bar(
                    ui,
                    "cresc",
                    "Pitch stability",
                    r.stability_score,
                    &format!("±{:.0}¢ wobble", r.pitch_sd_cents),
                );
                score_bar(
                    ui,
                    "cresc",
                    "On target",
                    r.target_score,
                    &format!("{:.0}¢ average distance", r.mean_abs_cents_off),
                );
                score_bar(
                    ui,
                    "cresc",
                    "Loudness ramp",
                    r.ramp_score,
                    &format!("{:+.1} dB over the swell", r.end_db - r.start_db),
                );
                ui.add_space(4.0);
                scope::loudness_curve(
                    ui,
                    &self.crescendo.frames,
                    Vec2::new(ui.available_width(), 70.0),
                    theme::GOLD,
                );
                saved_line(ui, &self.crescendo.att);
            });
        } else if phase == Phase::Done
            && let Some(m) = &self.crescendo.att.message
        {
            ui.colored_label(theme::GOLD, m);
        }
    }

    // ---- humming ---------------------------------------------------------------------------

    fn hum_ui(&mut self, ui: &mut egui::Ui) {
        let phase = self.hum.att.phase;
        let idle = !self.hum.att.active();
        let hz = midi_to_hz(self.hum.target_midi as f32);
        control_rows(ui, 840.0, 3, |ui, group| match group {
            0 => {
                ui.label("Target note");
                note_picker(ui, "hum-note", &mut self.hum.target_midi, idle);
                ui.label(dim(format!("{hz:.1} Hz")));
            }
            1 => self.tone_button(ui, hz),
            _ => self.tone_volume(ui),
        });
        self.tone_note(ui);
        control_rows(ui, 480.0, 2, |ui, group| {
            if group == 0 {
                ui.add_enabled(
                    idle,
                    egui::Slider::new(&mut self.hum.secs, 5.0..=20.0)
                        .text("seconds")
                        .integer(),
                );
                return;
            }
            match self.run_button(ui, phase, "Start humming") {
                Run::Start => self.start_hum(),
                Run::Stop => self.finish_hum(),
                Run::None => {}
            }
        });
        let now = self.now();
        let target = self.hum.target_midi as f32;
        let lock = self.near_lock(target, 25.0);
        let mut s = Scope::new("hum", &self.trace, now);
        s.target = Some(target);
        s.tolerance_cents = 40.0;
        s.lock = lock;
        s.fold_octaves = true;
        let rect = scope::show(ui, &s, &mut self.fx);
        countdown_overlay(ui, rect, &self.hum.att, now, "Lips together: mmm");
        self.live_readout(ui, Some(target));
        ui.add_space(2.0);
        self.resonance_meter(ui);
        if self.hum.att.phase == Phase::Running {
            let frac = (self.hum.att.elapsed(now) / self.hum.secs).clamp(0.0, 1.0);
            ui.add(
                egui::ProgressBar::new(frac)
                    .fill(theme::ACCENT)
                    .text("Hold it steady")
                    .animate(true),
            );
        }
        if let Some(r) = self.hum.result.clone() {
            theme::card(ui, Some(theme::score_color(r.overall_score)), |ui| {
                ui.set_width(ui.available_width());
                let sub = format!(
                    "{:.0}% within ±50¢ · {:.1} s voiced",
                    r.hold.on_target * 100.0,
                    r.hold.voiced_secs
                );
                self.result_head(
                    ui,
                    "hum-ring",
                    r.overall_score,
                    if r.completed {
                        "Nice, steady hum"
                    } else {
                        "Try to hold it longer"
                    },
                    &sub,
                );
                score_bar(
                    ui,
                    "hum",
                    "Pitch stability",
                    r.stability_score,
                    &format!("±{:.0}¢ wobble", r.hold.sd_cents),
                );
                score_bar(
                    ui,
                    "hum",
                    "On target",
                    r.target_score,
                    &format!("{:.0}¢ average distance", r.hold.mean_abs_cents),
                );
                score_bar(
                    ui,
                    "hum",
                    "Steady loudness",
                    r.steadiness_score,
                    &format!("±{:.1} dB", r.loudness_sd_db),
                );
                if let Some(res) = r.resonance_score {
                    score_bar(
                        ui,
                        "hum",
                        "Buzz (heuristic)",
                        res,
                        &format!(
                            "2–4 kHz {:+.0} dB, HNR {:.0} dB",
                            r.ring_db.unwrap_or(0.0),
                            r.hnr_db.unwrap_or(0.0)
                        ),
                    );
                }
                saved_line(ui, &self.hum.att);
            });
        } else if phase == Phase::Done
            && let Some(m) = &self.hum.att.message
        {
            ui.colored_label(theme::GOLD, m);
        }
    }

    /// The live "buzz" gauge from the resonance heuristic.
    fn resonance_meter(&self, ui: &mut egui::Ui) {
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(section("Buzz meter"));
                ui.label(
                    RichText::new("a rough guide, not a measurement")
                        .small()
                        .color(TEXT_DIM),
                );
            });
            let v = self.hum.live_resonance;
            let shown = ui.ctx().animate_value_with_time(
                egui::Id::unique("res-meter"),
                v.unwrap_or(0.0),
                0.15,
            );
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(
                rect,
                CornerRadius::same(9),
                Color32::from_rgb(0x09, 0x0B, 0x1A),
            );
            for (a, b, c) in [
                (0.0, 0.35, theme::alpha(theme::CORAL, 50)),
                (0.35, 0.65, theme::alpha(theme::GOLD, 50)),
                (0.65, 1.0, theme::alpha(theme::GREEN, 50)),
            ] {
                p.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(rect.left() + rect.width() * a, rect.top()),
                        Pos2::new(rect.left() + rect.width() * b, rect.bottom()),
                    ),
                    0.0,
                    c,
                );
            }
            if v.is_some() {
                let x = rect.left() + rect.width() * (shown / 100.0).clamp(0.0, 1.0);
                p.circle_filled(Pos2::new(x, rect.center().y), 9.0, theme::TEXT);
                p.circle_filled(
                    Pos2::new(x, rect.center().y),
                    5.0,
                    theme::score_color(shown),
                );
            }
            p.rect_stroke(
                rect,
                CornerRadius::same(9),
                Stroke::new(1.0, theme::STROKE),
                StrokeKind::Inside,
            );
            let word = match v {
                None => "hum to light it up",
                Some(x) if x < 35.0 => "dark / soft: try smiling slightly and thinking forward",
                Some(x) if x < 65.0 => "balanced",
                Some(_) => "bright, forward buzz",
            };
            ui.label(dim(format!(
                "{word}. More energy around 2–4 kHz and a cleaner tone move it right."
            )));
        });
    }

    // ---- lip trill ---------------------------------------------------------------------------

    fn trill_ui(&mut self, ui: &mut egui::Ui) {
        let phase = self.trill.att.phase;
        let idle = !self.trill.att.active();
        let hz = midi_to_hz(self.trill.start_midi as f32);
        control_rows(ui, 1040.0, 4, |ui, group| match group {
            0 => {
                ui.label("Glide");
                ui.add_enabled_ui(idle, |ui| {
                    egui::ComboBox::from_id_salt("contour")
                        .selected_text(CONTOURS[self.trill.contour].name)
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            for (i, c) in CONTOURS.iter().enumerate() {
                                ui.selectable_value(
                                    &mut self.trill.contour,
                                    i,
                                    format!("{} ({:.0} s)", c.name, c.secs),
                                );
                            }
                        });
                });
            }
            1 => {
                ui.label("Start note");
                note_picker(ui, "trill-note", &mut self.trill.start_midi, idle);
            }
            2 => self.tone_button(ui, hz),
            _ => self.tone_volume(ui),
        });
        self.tone_note(ui);
        control_rows(ui, 640.0, 2, |ui, group| {
            if group == 1 {
                let hint = "Pick a start note in your comfortable range; octaves are forgiven.";
                ui.add(egui::Label::new(dim(hint)).wrap());
                return;
            }
            match self.run_button(ui, phase, "Start glide") {
                Run::Start => self.start_trill(),
                Run::Stop => self.finish_trill(),
                Run::None => {}
            }
        });
        let contour = CONTOURS[self.trill.contour];
        let secs = contour.secs;
        let start = self.trill.start_midi as f32;
        let (c_lo, c_hi) = contour.range();
        let now = self.now();
        let rel = match phase {
            Phase::Running => self.trill.att.elapsed(now).clamp(0.0, secs),
            Phase::Done => secs,
            _ => 0.0,
        };
        let guide = move |t: f32| {
            (0.0..=secs)
                .contains(&t)
                .then(|| start + contour.semitones_at(t / secs))
        };
        let frames: &[Frame] = if matches!(phase, Phase::Running | Phase::Done) {
            &self.trill.frames
        } else {
            &[]
        };
        let mut s = Scope::new("trill", frames, rel);
        s.window = secs;
        s.timeline_start = Some(0.0);
        s.guide = Some(&guide);
        s.fold_octaves = true;
        s.y_range = Some((start + c_lo - 3.0, start + c_hi + 3.0));
        let rect = scope::show(ui, &s, &mut self.fx);
        countdown_overlay(
            ui,
            rect,
            &self.trill.att,
            now,
            "Buzz the lips and follow the line",
        );
        self.live_readout(ui, None);
        if phase == Phase::Running {
            ui.add(
                egui::ProgressBar::new((rel / secs).clamp(0.0, 1.0))
                    .fill(theme::CORAL)
                    .text(contour.name)
                    .animate(true),
            );
        }
        if let Some(r) = self.trill.result.clone() {
            theme::card(ui, Some(theme::score_color(r.overall_score)), |ui| {
                ui.set_width(ui.available_width());
                let sub = format!(
                    "{:.0}% of the glide voiced · {:.0}% on the line",
                    r.voiced_ratio * 100.0,
                    r.on_contour_ratio * 100.0
                );
                self.result_head(
                    ui,
                    "trill-ring",
                    r.overall_score,
                    if r.completed {
                        "Smooth glide"
                    } else {
                        "Almost: keep the sound going"
                    },
                    &sub,
                );
                score_bar(
                    ui,
                    "trill",
                    "Following the line",
                    r.tracking_score,
                    &format!("{:.0}¢ average error", r.mean_abs_cents_error),
                );
                score_bar(
                    ui,
                    "trill",
                    "Coverage",
                    r.coverage_score,
                    &format!("{:.0}% voiced", r.voiced_ratio * 100.0),
                );
                score_bar(
                    ui,
                    "trill",
                    "Smoothness",
                    r.smoothness_score,
                    &format!("{:.0}% of steps jumped", r.jump_ratio * 100.0),
                );
                saved_line(ui, &self.trill.att);
            });
        } else if phase == Phase::Done
            && let Some(m) = &self.trill.att.message
        {
            ui.colored_label(theme::GOLD, m);
        }
    }

    // ---- breathing -----------------------------------------------------------------------------

    fn breath_ui(&mut self, ui: &mut egui::Ui) {
        let phase = self.breath.att.phase;
        let idle = !self.breath.att.active();
        control_rows(ui, 700.0, 3, |ui, group| match group {
            0 => {
                ui.add_enabled(
                    idle,
                    egui::Slider::new(&mut self.breath.plan.exhale_secs, 5.0..=20.0)
                        .text("exhale seconds")
                        .integer(),
                );
            }
            1 => {
                ui.add_enabled(
                    idle,
                    egui::Slider::new(&mut self.breath.plan.cycles, 1..=8).text("breaths"),
                );
            }
            _ => match self.run_button(ui, phase, "Start breathing") {
                Run::Start => self.start_breathing(),
                Run::Stop => self.finish_breathing(false),
                Run::None => {}
            },
        });
        let now = self.now();
        let rel = self.breath.att.elapsed(now);
        let state = (phase == Phase::Running)
            .then(|| self.breath.plan.state_at(rel))
            .flatten();
        let gate = self.gate_db();
        let hissing = self.latest.is_some_and(|f| f.db >= gate);

        let counting_in = phase == Phase::CountIn;
        theme::two_up(ui, |ui, part| {
            if part == 0 {
                // The pacer orb.
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 330.0), Sense::hover());
                let p = ui.painter_at(rect);
                p.rect_filled(
                    rect,
                    CornerRadius::same(14),
                    Color32::from_rgb(0x09, 0x0B, 0x1A),
                );
                p.rect_stroke(
                    rect,
                    CornerRadius::same(14),
                    Stroke::new(1.0, theme::STROKE),
                    StrokeKind::Inside,
                );
                let c = rect.center();
                let max_r = rect.height().min(rect.width()) * 0.40;
                let ease = |x: f32| 0.5 - 0.5 * (std::f32::consts::PI * x.clamp(0.0, 1.0)).cos();
                let (scale, label, sub) = match state {
                    Some(s) => match s.phase {
                        BreathPhase::Inhale => (
                            0.3 + 0.7 * ease(s.progress),
                            "Breathe in",
                            "low and wide, ribs and belly",
                        ),
                        BreathPhase::Hold => (1.0, "Hold", "relaxed, no tension"),
                        BreathPhase::Exhale => (
                            1.0 - 0.7 * s.progress,
                            "Hiss out: sss",
                            "slow and even, like air from a tyre",
                        ),
                    },
                    // The countdown is drawn over the orb.
                    None if counting_in => (0.3, "", ""),
                    None => (0.3, "Ready", "press Start"),
                };
                p.circle_stroke(
                    c,
                    max_r,
                    Stroke::new(1.5, theme::alpha(theme::TEXT_DIM, 70)),
                );
                let r = max_r * scale;
                let live = if hissing && state.is_some_and(|s| s.phase == BreathPhase::Exhale) {
                    theme::GREEN
                } else {
                    theme::TEAL
                };
                p.circle_filled(c, r * 1.25, theme::alpha(live, 18));
                p.circle_filled(c, r * 1.1, theme::alpha(live, 36));
                p.circle_filled(c, r, theme::alpha(live, 170));
                p.circle_stroke(c, r, Stroke::new(3.0, live));
                p.text(
                    c,
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(26.0),
                    Color32::WHITE,
                );
                p.text(
                    c + Vec2::new(0.0, 28.0),
                    Align2::CENTER_CENTER,
                    sub,
                    FontId::proportional(13.0),
                    theme::TEXT,
                );
                if let Some(s) = state {
                    p.text(
                        Pos2::new(rect.center().x, rect.bottom() - 22.0),
                        Align2::CENTER_CENTER,
                        format!("{:.0} s", s.remaining.ceil()),
                        FontId::proportional(22.0),
                        theme::TEXT_DIM,
                    );
                    for i in 0..self.breath.plan.cycles {
                        let x = rect.center().x
                            + (i as f32 - (self.breath.plan.cycles as f32 - 1.0) / 2.0) * 18.0;
                        let col = if i < s.cycle {
                            theme::GREEN
                        } else if i == s.cycle {
                            theme::TEAL
                        } else {
                            theme::STROKE
                        };
                        p.circle_filled(Pos2::new(x, rect.top() + 20.0), 5.5, col);
                    }
                }
                countdown_overlay(
                    ui,
                    rect,
                    &self.breath.att,
                    now,
                    "Sit tall and relax your shoulders",
                );
            } else {
                // Loudness of the hiss.
                theme::card(ui, None, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(section("Your hiss"));
                    scope::level_meter(
                        ui,
                        self.latest.map_or(-100.0, |f| f.db),
                        Some(gate),
                        ui.available_width(),
                    );
                    let msg = match (state.map(|s| s.phase), hissing) {
                        (Some(BreathPhase::Exhale), true) => ("Good: keep it steady", theme::GREEN),
                        (Some(BreathPhase::Exhale), false) => {
                            ("Hiss a little louder, closer to the mic", theme::GOLD)
                        }
                        (Some(_), _) => ("Wait for the exhale", TEXT_DIM),
                        _ => ("Make an 'sss' to test the level", TEXT_DIM),
                    };
                    ui.label(RichText::new(msg.0).color(msg.1));
                    ui.add_space(6.0);
                    ui.label(section("This breath"));
                    let cyc = state.map(|s| s.cycle as usize);
                    let frames: &[Frame] = cyc
                        .and_then(|c| self.breath.exhales.get(c))
                        .map_or(&[], |v| v.as_slice());
                    scope::loudness_curve(
                        ui,
                        frames,
                        Vec2::new(ui.available_width(), 120.0),
                        theme::TEAL,
                    );
                    ui.label(dim("Aim for a long, flat line: the longer and steadier the hiss, the higher the score."));
                    let plan = self.breath.plan;
                    ui.label(dim(format!(
                        "Plan: in {:.0} s · hold {:.0} s · out {:.0} s × {}",
                        plan.inhale_secs, plan.hold_secs, plan.exhale_secs, plan.cycles
                    )));
                });
            }
        });
        if let Some(r) = self.breath.result.clone() {
            theme::card(ui, Some(theme::score_color(r.overall_score)), |ui| {
                ui.set_width(ui.available_width());
                let sub = format!(
                    "longest hiss {:.1} s of {:.0} s planned",
                    r.longest_secs, r.plan.exhale_secs
                );
                self.result_head(
                    ui,
                    "breath-ring",
                    r.overall_score,
                    if r.completed {
                        "Steady breathing"
                    } else {
                        "Stopped early"
                    },
                    &sub,
                );
                score_bar(
                    ui,
                    "breath",
                    "Duration",
                    r.duration_score,
                    &format!("{:.1} s longest", r.longest_secs),
                );
                score_bar(
                    ui,
                    "breath",
                    "Steadiness",
                    r.steadiness_score,
                    &format!("±{:.1} dB wobble", r.mean_sd_db),
                );
                for e in &r.exhales {
                    score_bar(
                        ui,
                        "breath-n",
                        &format!("Breath {}", e.cycle + 1),
                        e.score,
                        &format!("{:.1} s", e.sustained_secs),
                    );
                }
                saved_line(ui, &self.breath.att);
            });
        } else if phase == Phase::Done
            && let Some(m) = &self.breath.att.message
        {
            ui.colored_label(theme::GOLD, m);
        }
    }

    // ---- pitch range -----------------------------------------------------------------------------

    fn range_ui(&mut self, ui: &mut egui::Ui) {
        let phase = self.range.att.phase;
        control_rows(ui, 860.0, 2, |ui, group| {
            if group == 1 {
                let hint = "Slide from your lowest comfortable note to your highest. \
                            Hold each end for a third of a second.";
                ui.add(egui::Label::new(dim(hint)).wrap());
                return;
            }
            match self.run_button(ui, phase, "Start exploring") {
                Run::Start => self.start_range(),
                Run::Stop => self.finish_range(),
                Run::None => {}
            }
        });
        let now = self.now();
        let mut s = Scope::new("range", &self.trace, now);
        s.window = 10.0;
        let _ = scope::show(ui, &s, &mut self.fx);
        self.live_readout(ui, None);
        let t = &self.range.tracker;
        let span = match (t.lowest_hz, t.highest_hz) {
            (Some(lo), Some(hi)) => Some((hz_to_midi(lo), hz_to_midi(hi))),
            _ => None,
        };
        let cur = self.latest.and_then(|f| f.hz).map(hz_to_midi);
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            control_rows(ui, 640.0, 2, |ui, group| {
                if group == 0 {
                    for (label, hz) in
                        [("Lowest held", t.lowest_hz), ("Highest held", t.highest_hz)]
                    {
                        ui.vertical(|ui| {
                            ui.label(section(label));
                            ui.label(
                                RichText::new(
                                    NoteReading::from_hz(hz.unwrap_or(0.0))
                                        .map_or("—".into(), |n| n.label()),
                                )
                                .size(28.0)
                                .strong(),
                            );
                        });
                        ui.add_space(24.0);
                    }
                } else if let Some(sp) = t.span_semitones() {
                    ui.vertical(|ui| {
                        ui.label(section("Span"));
                        ui.label(
                            RichText::new(format!("{:.1} semitones", sp))
                                .size(28.0)
                                .strong()
                                .color(theme::TEAL),
                        );
                    });
                }
            });
            theme::piano_strip(
                ui,
                (36, 84),
                span,
                cur.filter(|_| phase == Phase::Running),
                70.0,
            );
            saved_line(ui, &self.range.att);
            if phase == Phase::Done
                && self.range.att.saved_id.is_none()
                && let Some(m) = &self.range.att.message
            {
                ui.colored_label(theme::GOLD, m);
            }
        });
    }

    // ---- pitch match -------------------------------------------------------------------------------

    fn match_ui(&mut self, ui: &mut egui::Ui) {
        let phase = self.matching.att.phase;
        let idle = !self.matching.att.active();
        control_rows(ui, 560.0, 2, |ui, group| {
            if group == 0 {
                let mut rounds = self.matching.rounds as u32;
                ui.add_enabled(idle, egui::Slider::new(&mut rounds, 3..=10).text("rounds"));
                self.matching.rounds = rounds as usize;
                return;
            }
            match self.run_button(ui, phase, "Start game") {
                Run::Start => self.start_match(),
                Run::Stop => self.finish_match(),
                Run::None => {}
            }
            if phase == Phase::Running
                && self.matching.step == MatchStep::Sing
                && theme::quiet_button(ui, "Hear it again").clicked()
            {
                self.replay_match_tone();
            }
        });
        self.tone_note(ui);
        let now = self.now();
        let running = phase == Phase::Running;
        let target = running
            .then(|| self.matching.targets.get(self.matching.round).copied())
            .flatten();

        // Round pips and the prompt.
        let prompt_size = if theme::is_phone(ui) { 20.0 } else { 24.0 };
        control_rows(ui, 640.0, 2, |ui, group| {
            if group == 0 {
                for i in 0..self.matching.rounds {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    let col = match self.matching.outcomes.get(i) {
                        Some(o) if o.hit => theme::GREEN,
                        Some(_) => theme::CORAL,
                        None if running && i == self.matching.round => theme::ACCENT,
                        None => theme::STROKE,
                    };
                    ui.painter().circle_filled(rect.center(), 7.0, col);
                }
                ui.add_space(10.0);
                return;
            }
            let (text, color) = match (running, self.matching.step) {
                (false, _) => ("Hear a note, then sing it back".to_owned(), TEXT_DIM),
                (true, MatchStep::Listen) => ("Listen…".to_owned(), theme::ACCENT),
                (true, MatchStep::Sing) if now < self.matching.replay_until => {
                    ("Listen…".to_owned(), theme::ACCENT)
                }
                (true, MatchStep::Sing) => (
                    format!("Sing {}", target.map_or("it".into(), midi_name)),
                    theme::TEAL,
                ),
                (true, MatchStep::Pause { hit: true }) => ("Locked on!".to_owned(), theme::GOLD),
                (true, MatchStep::Pause { hit: false }) => {
                    ("Missed it: next one".to_owned(), theme::CORAL)
                }
            };
            ui.label(RichText::new(text).size(prompt_size).strong().color(color));
        });

        let lock = match self.matching.status {
            MatchStatus::Hit => Lock::Hit,
            MatchStatus::Holding(p) => Lock::Holding(p),
            MatchStatus::Searching => Lock::None,
        };
        let lock = if matches!(self.matching.step, MatchStep::Pause { hit: true }) && running {
            Lock::Hit
        } else {
            lock
        };
        let mut s = Scope::new("match", &self.trace, now);
        s.target = target.map(|m| m as f32);
        s.tolerance_cents = MATCH_TOLERANCE_CENTS;
        s.lock = lock;
        s.fold_octaves = true;
        let rect = scope::show(ui, &s, &mut self.fx);
        countdown_overlay(ui, rect, &self.matching.att, now, "First note coming up");
        self.live_readout(ui, target.map(|m| m as f32));
        if let Some(r) = self.matching.result.clone() {
            theme::card(ui, Some(theme::score_color(r.overall_score)), |ui| {
                ui.set_width(ui.available_width());
                let sub = match r.mean_time_to_hit {
                    Some(t) => format!(
                        "{} of {} matched · average {t:.1} s to lock on",
                        r.hits,
                        r.rounds.len()
                    ),
                    None => format!("{} of {} matched", r.hits, r.rounds.len()),
                };
                self.result_head(
                    ui,
                    "match-ring",
                    r.overall_score,
                    if r.completed {
                        "Great ear!"
                    } else {
                        "Keep training your ear"
                    },
                    &sub,
                );
                for (i, (o, pts)) in r.rounds.iter().zip(&r.points).enumerate() {
                    let note = self
                        .matching
                        .targets
                        .get(i)
                        .map_or("?".to_owned(), |m| midi_name(*m));
                    let detail = match o.time_to_hit {
                        Some(t) => format!("{t:.1} s · {:.0}¢ off on average", o.mean_abs_cents),
                        None => "missed".to_owned(),
                    };
                    score_bar(ui, "match", &format!("{}. {note}", i + 1), *pts, &detail);
                }
                saved_line(ui, &self.matching.att);
            });
        } else if phase == Phase::Done
            && let Some(m) = &self.matching.att.message
        {
            ui.colored_label(theme::GOLD, m);
        }
        let _ = COUNT_IN_SECS;
    }
}
