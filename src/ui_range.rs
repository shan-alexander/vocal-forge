//! The range-training screen: pick an exercise, sing its rounds, and see the
//! two ranges (touched and good quality). The rules live in [`crate::range`].

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use crate::analysis::Frame;
use crate::app::{Screen, VocalForgeApp};
use crate::db::{NewResult, RangeDay};
use crate::exercises::ExerciseKind;
use crate::holds::{HOLD_GOOD_SECS, SwellReading};
use crate::notes::{midi_name, midi_to_hz};
use crate::quality::GOOD_PART;
use crate::quality::NoteReading;
use crate::range::{
    CONTROL_ROUNDS, ControlReading, Direction, EXERCISES, Ends, HIGHEST_NOTE, History, LAG_SECS,
    LOWEST_NOTE, RangeExercise, RoundReading, Session, Stage, middle_level, read_round,
};
use crate::scope::{self, Scope};
use crate::theme::{self, TEXT_DIM, dim, display, section};
use crate::ui_exercises::control_rows;

/// Seconds the starting note plays before a round.
pub(crate) const CUE_SECS: f32 = 1.2;
/// Quiet time after it before the microphone counts as the singer, so the
/// tone's fade-out and the speaker's delay aren't scored.
pub(crate) const CUE_TAIL_SECS: f32 = 0.3;
/// Rest between rounds.
pub(crate) const REST_SECS: f32 = 3.0;
/// Longest a round waits for the speaker to open before going ahead silently.
const SPEAKER_WAIT_SECS: f32 = 3.0;
/// Silence after a soft hold that ends its round, so nobody waits out the clock.
const HOLD_ENDED_SECS: f32 = 2.0;
/// The soft-hold exercise, whose best is remembered per singer.
const SOFT_HOLD: &str = "range_soft_hold_ee";

/// The care reminder shown before and during a session.
const CARE: &str = "Skip it if you're hoarse or tired. Stop if it hurts or feels tight. \
                    Don't sing louder to reach a note. Rest between sets.";

/// Where a session is on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RangeStep {
    /// Choosing an exercise.
    #[default]
    Pick,
    /// The starting note is sounding; the microphone is ignored.
    Cue,
    /// The singer's turn.
    Sing,
    /// Between rounds.
    Rest,
    /// Session over, summary on screen.
    Summary,
}

/// State of the range-training screen.
#[derive(Default)]
pub(crate) struct RangeTraining {
    /// Index into [`EXERCISES`].
    pub selected: usize,
    /// Start note for a singer with no range yet.
    pub chosen: Option<i32>,
    pub step: RangeStep,
    pub step_t: f32,
    cue_give_up: f32,
    pub session: Option<Session>,
    /// This round's frames, timed from the start of the pattern.
    pub frames: Vec<Frame>,
    pub rounds: Vec<RoundReading>,
    middle_db: Option<f32>,
    pub touched: Ends,
    pub good: Ends,
    clean: Ends,
    /// Why the session was not saved, or that it was.
    pub message: Option<String>,
    history: Option<(&'static str, History)>,
    days: Option<Vec<RangeDay>>,
    /// The singer's best saved soft hold, once looked up.
    best_hold: Option<Option<f32>>,
}

impl RangeTraining {
    /// Forget the session and cached history, keeping the choices.
    pub(crate) fn reset(&mut self) {
        *self = RangeTraining {
            selected: self.selected,
            chosen: self.chosen,
            ..RangeTraining::default()
        };
    }

    pub(crate) fn exercise(&self) -> &'static RangeExercise {
        &EXERCISES[self.selected.min(EXERCISES.len() - 1)]
    }
}

fn span(ends: Ends) -> String {
    match (ends.low, ends.high) {
        (None, None) => "nothing yet".to_owned(),
        (Some(l), Some(h)) => format!("{} to {}", midi_name(l), midi_name(h)),
        (Some(l), None) => format!("low {}", midi_name(l)),
        (None, Some(h)) => format!("high {}", midi_name(h)),
    }
}

/// Totals over every day.
fn all_time(days: &[RangeDay]) -> (Ends, Ends) {
    let mut totals = (Ends::default(), Ends::default());
    for d in days {
        totals.0.widen(d.touched);
        totals.1.widen(d.good);
    }
    totals
}

/// The piano strip with the touched range lit on the keys and the good-quality
/// range as a bar underneath.
fn two_range_strip(ui: &mut egui::Ui, touched: Ends, good: Ends, now: Option<f32>) {
    let pair = |e: Ends| {
        let lo = e.low.or(e.high)?;
        Some((lo as f32, e.high.unwrap_or(lo) as f32))
    };
    theme::piano_strip(ui, (LOWEST_NOTE, HIGHEST_NOTE), None, now, 56.0);
    // One bar each, placed by semitone.
    let count = (HIGHEST_NOTE - LOWEST_NOTE + 1) as f32;
    for (label, ends, color) in [
        ("Touched", touched, theme::ACCENT),
        ("Good quality", good, theme::GREEN),
    ] {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 12.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(4), theme::alpha(color, 25));
        if let Some((lo, hi)) = pair(ends) {
            let x = |m: f32| rect.left() + rect.width() * (m - LOWEST_NOTE as f32) / count;
            // A single end is a mark, not a span.
            let marks: &[(f32, f32)] = if ends.low.is_some() && ends.high.is_some() {
                &[(lo, hi + 1.0)]
            } else {
                &[(lo, lo + 1.0)]
            };
            for &(a, b) in marks {
                let bar = Rect::from_x_y_ranges(x(a)..=x(b), rect.y_range());
                p.rect_filled(bar, CornerRadius::same(4), color);
            }
        }
        ui.label(RichText::new(format!("{label}: {}", span(ends))).color(color));
    }
}

fn part_bar(ui: &mut egui::Ui, label: &str, value: f32) {
    ui.horizontal(|ui| {
        ui.add_sized([150.0, 16.0], egui::Label::new(label));
        let width = (ui.available_width() - 40.0).min(180.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 9.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(4), theme::STROKE);
        let filled = Rect::from_min_size(
            rect.min,
            Vec2::new(rect.width() * value / 100.0, rect.height()),
        );
        p.rect_filled(filled, CornerRadius::same(4), theme::score_color(value));
        ui.label(format!("{value:.0}"));
    });
}

fn note_card(ui: &mut egui::Ui, (midi, reading): (i32, NoteReading), judged: bool) {
    let verdict = match reading.quality {
        None => "not reached",
        Some(_) if judged && reading.good() => "good quality",
        Some(_) => "touched",
    };
    ui.label(
        RichText::new(format!("{}: {verdict}", midi_name(midi)))
            .size(20.0)
            .strong(),
    );
    if let Some(q) = reading.quality {
        part_bar(ui, "Steadiness", q.steadiness);
        if judged {
            part_bar(ui, "Clarity", q.clarity);
            match q.loudness {
                Some(l) => part_bar(ui, "Level vs your middle", l),
                None => {
                    ui.label(dim("Level: no middle notes to compare with yet"));
                }
            }
        }
        part_bar(ui, "Length held", q.length);
        ui.label(dim(format!("Held {:.1} s", reading.held_secs)));
    }
}

/// The saved form of a control session.
fn control_result(session: &Session, rounds: &[RoundReading], demo: bool) -> NewResult {
    let scores: Vec<f32> = rounds
        .iter()
        .map(|r| match r.control {
            Some((_, ControlReading::Hold(n))) => {
                n.quality.map_or(0.0, |q| (q.steadiness + q.length) / 2.0)
            }
            Some((_, ControlReading::Swell(Some(s)))) => (s.rise + s.fade + s.pitch) / 3.0,
            _ => 0.0,
        })
        .collect();
    NewResult {
        kind: session.exercise.id.to_owned(),
        completed: session.done(),
        metrics: serde_json::json!({
            "overall_score": scores.iter().sum::<f32>() / scores.len().max(1) as f32,
            "rounds": rounds.len(),
            "clean_rounds": rounds.iter().filter(|r| r.clean).count(),
            "best_hold_secs": longest_hold(rounds),
            "demo_input": demo,
        }),
        ..Default::default()
    }
}

/// Whether the singer held a note for at least a second and has now stopped.
fn hold_has_ended(frames: &[Frame], now: f32) -> bool {
    let first = frames.iter().find(|f| f.hz.is_some());
    let last = frames.iter().rfind(|f| f.hz.is_some());
    first
        .zip(last)
        .is_some_and(|(a, b)| b.t - a.t >= 1.0 && now - b.t >= HOLD_ENDED_SECS)
}

/// The longest steady soft hold among these rounds.
fn longest_hold(rounds: &[RoundReading]) -> Option<f32> {
    rounds
        .iter()
        .filter_map(|r| match r.control {
            Some((_, ControlReading::Hold(n)))
                if n.quality.is_some_and(|q| q.steadiness >= GOOD_PART) =>
            {
                Some(n.held_secs)
            }
            _ => None,
        })
        .reduce(f32::max)
}

fn swell_bars(ui: &mut egui::Ui, s: &SwellReading) {
    part_bar(ui, "Swell, soft to louder", s.rise);
    part_bar(ui, "Fade, back to soft", s.fade);
    part_bar(ui, "Pitch staying put", s.pitch);
    ui.label(dim(format!(
        "Grew {:.0} dB and came back {:.0} dB (compared within this breath only). \
         Pitch drifted {:.0} cents.",
        s.rise_db, s.fall_db, s.drift_cents
    )));
}

/// What one round of a control exercise showed.
fn control_card(ui: &mut egui::Ui, note: i32, reading: ControlReading, best: Option<f32>) {
    let title = |ui: &mut egui::Ui, verdict: &str| {
        ui.label(
            RichText::new(format!("{}: {verdict}", midi_name(note)))
                .size(20.0)
                .strong(),
        );
    };
    match reading {
        ControlReading::Hold(n) => {
            let Some(q) = n.quality else {
                title(ui, "not heard on this note");
                return;
            };
            title(ui, &format!("held {:.1} s", n.held_secs));
            part_bar(ui, "Steadiness", q.steadiness);
            part_bar(ui, "Clarity", q.clarity);
            part_bar(ui, "Length held", q.length);
            ui.label(dim("Quieter is not marked down."));
            if let Some(best) = best {
                ui.label(dim(format!("Your best steady hold: {best:.1} s")));
            }
        }
        ControlReading::Swell(Some(s)) => {
            title(
                ui,
                if s.clean() {
                    "swell and fade"
                } else if s.rise_db < crate::holds::MIN_SWING_DB {
                    "no clear swell yet"
                } else if s.fall_db < crate::holds::MIN_SWING_DB {
                    "no clear fade yet"
                } else {
                    "not smooth yet"
                },
            );
            swell_bars(ui, &s);
        }
        ControlReading::Swell(None) => title(ui, "too little on this note to judge"),
    }
}

/// One round of a control exercise on a summary line.
fn control_line(midi: i32, reading: ControlReading) -> String {
    let parts = match reading {
        ControlReading::Hold(n) => n.quality.map(|q| {
            format!(
                "held {:.1} s, steady {:.0}, clear {:.0}",
                n.held_secs, q.steadiness, q.clarity
            )
        }),
        ControlReading::Swell(s) => s.map(|s| {
            format!(
                "swell {:.0}, fade {:.0}, pitch {:.0}",
                s.rise, s.fade, s.pitch
            )
        }),
    };
    let parts = parts.unwrap_or_else(|| "too little to judge".to_owned());
    format!("{}: {parts}", midi_name(midi))
}

/// The level of this breath, scaled to itself: there is no absolute loudness.
fn level_trace(ui: &mut egui::Ui, frames: &[Frame], secs: f32) {
    ui.label(dim("Your loudness, compared only with this breath"));
    let size = Vec2::new(ui.available_width(), 90.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(6),
        theme::STROKE.gamma_multiply(0.4),
    );
    let breath = crate::holds::one_breath(frames);
    let voiced = || breath.iter().filter(|f| f.hz.is_some());
    let (low, high) = voiced().fold((f32::MAX, f32::MIN), |(l, h), f| (l.min(f.db), h.max(f.db)));
    // At least 20 dB from top to bottom, so a steady note looks steady.
    let span = (high - low).max(20.0);
    let points: Vec<Pos2> = voiced()
        .map(|f| {
            Pos2::new(
                rect.left() + rect.width() * (f.t / secs).clamp(0.0, 1.0),
                rect.bottom() - 6.0 - (rect.height() - 12.0) * (f.db - low) / span,
            )
        })
        .collect();
    p.add(egui::Shape::line(points, Stroke::new(2.5, theme::GOLD)));
}

impl VocalForgeApp {
    fn saved_best_hold(&mut self) -> Option<f32> {
        if self.range_training.best_hold.is_none() {
            let best = match (&self.db, self.current_user) {
                (Some(db), Some(user)) => db.best_hold(user, SOFT_HOLD).unwrap_or_default(),
                _ => None,
            };
            self.range_training.best_hold = Some(best);
        }
        self.range_training.best_hold.flatten()
    }

    /// The best steady hold, counting the session on screen.
    fn best_hold(&mut self) -> Option<f32> {
        let now = longest_hold(&self.range_training.rounds);
        self.saved_best_hold()
            .into_iter()
            .chain(now)
            .reduce(f32::max)
    }

    fn range_history_for_selected(&mut self) -> History {
        let id = self.range_training.exercise().id;
        if let Some((cached, history)) = self.range_training.history
            && cached == id
        {
            return history;
        }
        let history = match (&self.db, self.current_user) {
            (Some(db), Some(user)) => db.range_history(user, id).unwrap_or_else(|e| {
                self.status = Some(format!("Could not load your range: {e:#}"));
                History::default()
            }),
            _ => History::default(),
        };
        self.range_training.history = Some((id, history));
        history
    }

    fn range_days(&mut self) -> &[RangeDay] {
        if self.range_training.days.is_none() {
            let days = match (&self.db, self.current_user) {
                (Some(db), Some(user)) => db.range_days(user).unwrap_or_default(),
                _ => Vec::new(),
            };
            self.range_training.days = Some(days);
        }
        self.range_training.days.as_deref().unwrap_or_default()
    }

    /// The start note offered when nothing is known: the voice type's middle.
    fn default_start_note(&self) -> i32 {
        let voice = self.user().and_then(|u| u.voice_type.as_deref());
        crate::exercises::default_target_midi(voice)
    }

    /// The session the Start button would run.
    pub(crate) fn planned_range_session(&mut self) -> Option<Session> {
        let history = self.range_history_for_selected();
        let chosen = self
            .range_training
            .chosen
            .unwrap_or_else(|| self.default_start_note());
        Session::new(self.range_training.exercise(), history, Some(chosen))
    }

    pub(crate) fn start_range_training(&mut self) {
        let Some(session) = self.planned_range_session() else {
            return;
        };
        let state = &mut self.range_training;
        state.reset();
        state.session = Some(session);
        self.cue_round(self.now());
    }

    fn cue_round(&mut self, now: f32) {
        let Some(session) = self.range_training.session else {
            return;
        };
        self.range_training.step = RangeStep::Cue;
        self.range_training.step_t = now;
        self.range_training.cue_give_up = now + SPEAKER_WAIT_SECS;
        self.set_tone(true, session.cue_hz());
        self.tone_until = Some(now + CUE_SECS);
    }

    /// Keep a frame only while it is the singer's turn: nothing heard while the
    /// starting note sounds is ever recorded.
    pub(crate) fn range_training_frame(&mut self, f: Frame) {
        let state = &mut self.range_training;
        if state.step == RangeStep::Sing && f.t >= state.step_t {
            state.frames.push(Frame {
                t: f.t - state.step_t,
                ..f
            });
        }
    }

    pub(crate) fn tick_range_training(&mut self, now: f32) {
        let Some(session) = self.range_training.session else {
            return;
        };
        let since = now - self.range_training.step_t;
        match self.range_training.step {
            // The speaker is still opening: the note has not been heard yet.
            RangeStep::Cue
                if self.tone_pending.is_some() && now < self.range_training.cue_give_up =>
            {
                self.range_training.step_t = now;
                self.tone_until = Some(now + CUE_SECS);
            }
            RangeStep::Cue if since >= CUE_SECS + CUE_TAIL_SECS => {
                self.range_training.step = RangeStep::Sing;
                self.range_training.step_t = now;
                self.range_training.frames.clear();
                if let Some(input) = &self.input {
                    input.restart_demo(session.exercise.contour.secs);
                }
            }
            RangeStep::Sing
                if since >= session.exercise.contour.secs + LAG_SECS
                    || (session.exercise.direction == Direction::Hold
                        && hold_has_ended(&self.range_training.frames, since)) =>
            {
                self.end_round(now);
            }
            RangeStep::Rest if since >= REST_SECS => {
                if session.done() {
                    self.finish_range_training();
                } else {
                    self.cue_round(now);
                }
            }
            _ => {}
        }
    }

    fn end_round(&mut self, now: f32) {
        let state = &mut self.range_training;
        let Some(session) = &mut state.session else {
            return;
        };
        // The first round starts well inside the range: its level is "middle".
        state.middle_db = state.middle_db.or_else(|| middle_level(&state.frames));
        let reading = read_round(session, &state.frames, state.middle_db);
        state.touched.widen(reading.touched());
        state.good.widen(reading.good(session.exercise.sound));
        if reading.clean {
            let (low, high) = session.edges();
            let works = session.exercise.direction;
            state.clean.widen(Ends {
                low: works.works_low().then_some(low),
                high: works.works_high().then_some(high),
            });
        }
        session.advance(reading.clean);
        state.rounds.push(reading);
        state.step = RangeStep::Rest;
        state.step_t = now;
    }

    /// End the session, saving the rounds sung so far.
    pub(crate) fn finish_range_training(&mut self) {
        self.set_tone(false, self.tone_hz);
        let Some(session) = self.range_training.session else {
            return;
        };
        if self.range_training.rounds.is_empty() {
            self.range_training.reset();
            return;
        }
        let message = match self.save_range_session(&session) {
            Ok(()) => "Saved.".to_owned(),
            Err(e) => e,
        };
        let state = &mut self.range_training;
        state.step = RangeStep::Summary;
        state.message = Some(message);
    }

    fn save_range_session(&mut self, session: &Session) -> Result<(), String> {
        let demo = self.is_demo();
        let db = self.db.as_ref().ok_or("No database available.")?;
        let user = self
            .current_user
            .ok_or("Pick or create a profile to save results.")?;
        if self.session_id.is_none() {
            let started = db.start_session(user).map_err(|e| format!("{e:#}"))?;
            self.session_id = Some(started.id);
        }
        let state = &self.range_training;
        let hz = |m: Option<i32>| m.map(|m| f64::from(midi_to_hz(m as f32)));
        let follow: Vec<f32> = state
            .rounds
            .iter()
            .map(|r| r.glide.as_ref().map_or(0.0, |g| g.overall_score))
            .collect();
        if session.exercise.direction.is_control() {
            // No range_results row: a control exercise never widens a range.
            let result = control_result(session, &state.rounds, demo);
            db.record_result(self.session_id.expect("set above"), &result)
                .map_err(|e| format!("{e:#}"))?;
            self.history = None;
            self.home = None;
            self.range_training.best_hold = None;
            return Ok(());
        }
        let result = NewResult {
            kind: session.exercise.id.to_owned(),
            lowest_hz: hz(state.touched.low),
            highest_hz: hz(state.touched.high),
            completed: session.done(),
            metrics: serde_json::json!({
                "overall_score": follow.iter().sum::<f32>() / follow.len().max(1) as f32,
                "rounds": state.rounds.len(),
                "clean_rounds": state.rounds.iter().filter(|r| r.clean).count(),
                "touched": state.touched,
                "good": state.good,
                "demo_input": demo,
            }),
            ..Default::default()
        };
        db.record_range_result(
            self.session_id.expect("set above"),
            &result,
            state.good,
            state.clean,
        )
        .map_err(|e| format!("{e:#}"))?;
        self.history = None;
        self.home = None;
        self.range_training.history = None;
        self.range_training.days = None;
        Ok(())
    }

    // ---- screen --------------------------------------------------------------

    pub(crate) fn range_training_screen(&mut self, ui: &mut egui::Ui) {
        let singer = self.user().map(|u| format!("for {}", u.name));
        self.exercise_head(ui, "Range training", singer);
        ui.label(RichText::new(CARE).color(theme::GOLD));
        if self.is_demo() {
            crate::ui_exercises::demo_note(ui);
        }
        if self.current_user.is_none() {
            ui.label(dim("No singer selected: results won't be saved."));
        }
        if self.input_pending.is_some() || self.input.is_none() || self.input_message.is_some() {
            self.input_status(ui);
        }
        ui.add_space(4.0);
        match self.range_training.step {
            RangeStep::Pick => self.range_picker(ui),
            RangeStep::Summary => self.range_summary(ui),
            _ => self.range_round(ui),
        }
        ui.add_space(10.0);
        self.range_ranges_card(ui);
        ui.add_space(24.0);
    }

    fn range_picker(&mut self, ui: &mut egui::Ui) {
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            for (label, ways) in [
                ("Low notes", &[Direction::Down][..]),
                ("High notes", &[Direction::Up]),
                ("Whole range", &[Direction::Both]),
                ("Soft control", &[Direction::Hold, Direction::Swell]),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized([110.0, 22.0], egui::Label::new(section(label)));
                    for (i, e) in EXERCISES.iter().enumerate() {
                        if ways.contains(&e.direction) {
                            let chosen = self.range_training.selected == i;
                            if ui.selectable_label(chosen, e.contour.name).clicked() {
                                self.range_training.selected = i;
                            }
                        }
                    }
                });
            }
        });
        let exercise = self.range_training.exercise();
        let history = self.range_history_for_selected();
        let Some(plan) = self.planned_range_session() else {
            return;
        };
        let way = exercise.direction;
        let resumes = (way.works_low() && history.last_clean.low.is_some())
            || (way.works_high() && history.last_clean.high.is_some());
        let measured = if way.is_control() {
            history.comfortable().is_some()
        } else {
            (!way.works_low() || history.measured.low.is_some())
                && (!way.works_high() || history.measured.high.is_some())
        };
        let best = (exercise.id == SOFT_HOLD)
            .then(|| self.saved_best_hold())
            .flatten();
        theme::card(ui, Some(theme::ACCENT), |ui| {
            ui.set_width(ui.available_width());
            ui.label(display(exercise.contour.name, 22.0));
            ui.label(format!(
                "{} Sing: {}.",
                exercise.hint,
                exercise.sound.label()
            ));
            ui.label(dim(format!("Tip: {}", exercise.tip)));
            if !exercise.sound.judges_tone() {
                ui.label(dim(
                    "Bubbled and straw notes count as touched, not as good quality.",
                ));
            }
            let (low, high) = plan.edges();
            let first = match way {
                Direction::Down => format!("lowest note {}", midi_name(low)),
                Direction::Up => format!("highest note {}", midi_name(high)),
                Direction::Both => format!("{} to {}", midi_name(low), midi_name(high)),
                Direction::Hold | Direction::Swell => midi_name(low),
            };
            let why = if resumes {
                "just inside where you last sang cleanly"
            } else if way.is_control() && measured {
                "well inside what you already sing"
            } else if measured {
                "well inside your measured range"
            } else {
                "from the start note below"
            };
            if way.is_control() {
                ui.label(format!(
                    "{CONTROL_ROUNDS} rounds on {first}, {why}. The note never moves."
                ));
            } else {
                ui.label(format!(
                    "Round 1 of up to {}: {first}, {why}. A semitone further after each clean round.",
                    plan.max_rounds()
                ));
            }
            if exercise.id == SOFT_HOLD {
                ui.label(dim(match best {
                    Some(b) => format!("Your best steady hold: {b:.1} s"),
                    None => format!(
                        "Full marks for length at {HOLD_GOOD_SECS:.0} s. No need to run out of breath."
                    ),
                }));
            }
            if !resumes && !measured {
                ui.horizontal_wrapped(|ui| {
                    ui.label("No range for you yet.");
                    if ui.button("Measure my range first").clicked() {
                        self.set_screen(Screen::Exercise(ExerciseKind::PitchRange));
                    }
                    ui.label("or pick a comfortable start note:");
                    let mut midi = self
                        .range_training
                        .chosen
                        .unwrap_or_else(|| self.default_start_note());
                    if ui.small_button("−").clicked() {
                        midi -= 1;
                    }
                    ui.label(RichText::new(midi_name(midi)).strong());
                    if ui.small_button("+").clicked() {
                        midi += 1;
                    }
                    self.range_training.chosen = Some(midi.clamp(LOWEST_NOTE + 6, 72));
                });
            }
            ui.add_space(4.0);
            ui.add_enabled_ui(self.can_start(), |ui| {
                if theme::primary_button(ui, "Start").clicked() {
                    self.start_range_training();
                }
            });
            ui.label(dim(
                "The octave matters here. Headphones are best; the microphone is ignored while the starting note plays.",
            ));
        });
    }

    fn range_round(&mut self, ui: &mut egui::Ui) {
        let Some(session) = self.range_training.session else {
            return;
        };
        let exercise = session.exercise;
        let step = self.range_training.step;
        let now = self.now();
        let resting = step == RangeStep::Rest;
        let done_rounds = self.range_training.rounds.len();
        let round = if resting {
            done_rounds
        } else {
            done_rounds + 1
        };
        theme::card(ui, Some(theme::ACCENT), |ui| {
            ui.set_width(ui.available_width());
            control_rows(ui, 560.0, 2, |ui, group| {
                if group == 0 {
                    ui.label(display(exercise.contour.name, 22.0));
                    return;
                }
                ui.label(dim(if exercise.direction.is_control() {
                    format!("round {round} of {CONTROL_ROUNDS}")
                } else {
                    format!("round {round} of up to {}", session.max_rounds())
                }));
                if session.stage == Stage::Easy && !resting {
                    theme::chip(ui, "easy one to finish", theme::GREEN);
                }
            });
            let (text, color) = match step {
                RangeStep::Cue => ("Listen…".to_owned(), theme::ACCENT),
                RangeStep::Sing => (format!("Sing {}", exercise.sound.label()), theme::TEAL),
                _ => {
                    let clean = self.range_training.rounds.last().is_some_and(|r| r.clean);
                    let next = match (clean, session.stage) {
                        (_, Stage::Done) => "That was the last one.",
                        (true, _) if exercise.direction.is_control() => "Clean. Same note again.",
                        (false, _) if exercise.direction.is_control() => {
                            "Same note again, no hurry."
                        }
                        (true, Stage::Climb) => "Clean. Next one is a semitone further.",
                        (false, Stage::Retry) => "Not clean yet. Same note once more.",
                        (_, Stage::StepBack) => "Stepping back a semitone.",
                        (_, Stage::Easy) => "An easy one to finish.",
                        _ => "",
                    };
                    (format!("Rest. {next}"), theme::GOLD)
                }
            };
            ui.label(RichText::new(text).size(24.0).strong().color(color));
            ui.label(dim(exercise.hint));
            if !resting {
                let (root, scale) = session.placement();
                let (bottom, top) = exercise.contour.range();
                let secs = exercise.contour.secs;
                let guide = move |t: f32| {
                    (0.0..=secs)
                        .contains(&t)
                        .then(|| session.target_at(t / secs))
                };
                let rel = if step == RangeStep::Sing {
                    now - self.range_training.step_t
                } else {
                    0.0
                };
                let mut view = Scope::new("range-training", &self.range_training.frames, rel);
                view.window = secs + LAG_SECS;
                view.timeline_start = Some(0.0);
                view.guide = Some(&guide);
                view.tolerance_cents = 50.0;
                view.fold_octaves = false;
                view.y_range = Some((
                    root as f32 + bottom * scale - 4.0,
                    root as f32 + top * scale + 4.0,
                ));
                let swell = exercise.direction == Direction::Swell;
                view.height = if swell { 160.0 } else { 250.0 };
                scope::show(ui, &view, &mut self.fx);
                if swell {
                    level_trace(ui, &self.range_training.frames, secs);
                }
            } else if let Some(last) = self.range_training.rounds.last().cloned() {
                if let Some((note, reading)) = last.control {
                    let swell = exercise.direction == Direction::Swell;
                    if swell {
                        level_trace(ui, &self.range_training.frames, exercise.contour.secs);
                    }
                    let best = (!swell).then(|| self.best_hold()).flatten();
                    control_card(ui, note, reading, best);
                }
                let last = Some(&last);
                let judged = exercise.sound.judges_tone();
                let ends = last.into_iter().flat_map(|l| [l.low, l.high]).flatten();
                // Two notes side by side need this much.
                if ui.available_width() < 800.0 {
                    ends.for_each(|end| note_card(ui, end, judged));
                } else {
                    ui.horizontal_top(|ui| {
                        for end in ends {
                            ui.vertical(|ui| note_card(ui, end, judged));
                            ui.add_space(30.0);
                        }
                    });
                }
                if exercise.direction.is_control() {
                } else if let Some(g) = last.and_then(|l| l.glide.as_ref()) {
                    ui.label(dim(format!(
                        "Followed the pattern in the right octave {:.0}% of the time you sang.",
                        100.0 * g.on_contour_ratio
                    )));
                } else {
                    ui.label(dim("Too little sound to follow the pattern."));
                }
                ui.label(dim("An uncalibrated guide, not a health check."));
            }
            if ui.button("Stop").clicked() {
                self.finish_range_training();
            }
        });
    }

    fn range_summary(&mut self, ui: &mut egui::Ui) {
        let Some(session) = self.range_training.session else {
            return;
        };
        let control = session.exercise.direction.is_control();
        let best = (session.exercise.id == SOFT_HOLD)
            .then(|| self.best_hold())
            .flatten();
        let state = &self.range_training;
        let clean = state.rounds.iter().filter(|r| r.clean).count();
        let mut again = false;
        theme::card(ui, Some(theme::GREEN), |ui| {
            ui.set_width(ui.available_width());
            ui.label(display(
                format!("{}: done", session.exercise.contour.name),
                22.0,
            ));
            let total = state.rounds.len();
            let word = if total == 1 { "round" } else { "rounds" };
            ui.label(format!(
                "{clean} of {total} {word} clean. Rest before the next set."
            ));
            if control {
                ui.label("These work on control. Your two ranges are not changed.");
                if let Some(best) = best {
                    ui.label(format!("Your best steady hold: {best:.1} s"));
                }
            } else {
                ui.label(format!("Touched today: {}", span(state.touched)));
                ui.label(format!("Good quality today: {}", span(state.good)));
            }
            for (i, r) in state.rounds.iter().enumerate() {
                let notes: Vec<String> = [r.low, r.high]
                    .into_iter()
                    .flatten()
                    .map(|(midi, n)| {
                        let parts = n.quality.map_or_else(
                            || "not reached".to_owned(),
                            |q| {
                                if session.exercise.sound.judges_tone() {
                                    format!(
                                        "steady {:.0}, clear {:.0}, level {}, {:.1} s",
                                        q.steadiness,
                                        q.clarity,
                                        q.loudness.map_or("—".into(), |l| format!("{l:.0}")),
                                        n.held_secs
                                    )
                                } else {
                                    format!("steady {:.0}, {:.1} s", q.steadiness, n.held_secs)
                                }
                            },
                        );
                        format!("{}: {parts}", midi_name(midi))
                    })
                    .collect();
                let notes: Vec<String> = match r.control {
                    Some((midi, reading)) => vec![control_line(midi, reading)],
                    None => notes,
                };
                let mark = if r.clean { "clean" } else { "not yet" };
                ui.label(dim(format!("{}. {mark} · {}", i + 1, notes.join(" · "))));
            }
            if let Some(m) = &state.message {
                ui.label(m);
            }
            ui.label(dim(
                "Quality is an uncalibrated guide. It cannot hear strain or tell you a voice is healthy.",
            ));
            again = theme::primary_button(ui, "Choose another").clicked();
        });
        if again {
            self.range_training.reset();
        }
    }

    fn range_ranges_card(&mut self, ui: &mut egui::Ui) {
        let (mut touched, mut good) = all_time(self.range_days());
        touched.widen(self.range_training.touched);
        good.widen(self.range_training.good);
        let now = self.latest.and_then(|f| f.hz).map(crate::notes::hz_to_midi);
        let singing = self.range_training.step == RangeStep::Sing;
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            ui.label(section("Your two ranges"));
            two_range_strip(ui, touched, good, now.filter(|_| singing));
            ui.label(dim(format!(
                "The app listens from {} to {}.",
                midi_name(LOWEST_NOTE),
                midi_name(HIGHEST_NOTE)
            )));
        });
    }

    /// Both ranges over all time, if any range training has set a good note.
    pub(crate) fn range_totals_strip(&mut self, ui: &mut egui::Ui) -> bool {
        let (touched, good) = all_time(self.range_days());
        if good == Ends::default() {
            return false;
        }
        two_range_strip(ui, touched, good, None);
        true
    }

    /// Both ranges day by day, for the history screen.
    pub(crate) fn range_history_card(&mut self, ui: &mut egui::Ui) {
        let days = self.range_days();
        if days.is_empty() {
            return;
        }
        let days = &days[days.len().saturating_sub(14)..];
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            ui.label(section("Range over time"));
            let (all_t, all_g) = all_time(days);
            let lo = all_t
                .low
                .or(all_t.high)
                .unwrap_or(48)
                .min(all_g.low.unwrap_or(127))
                - 2;
            let hi = all_t
                .high
                .or(all_t.low)
                .unwrap_or(72)
                .max(all_g.high.unwrap_or(0))
                + 2;
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 170.0), Sense::hover());
            let p = ui.painter();
            let y =
                |m: i32| rect.bottom() - rect.height() * (m - lo) as f32 / (hi - lo).max(1) as f32;
            let small = egui::FontId::proportional(11.0);
            for m in (lo..=hi).filter(|m| m % 12 == 0) {
                p.hline(rect.x_range(), y(m), Stroke::new(1.0, theme::STROKE));
                p.text(
                    Pos2::new(rect.left(), y(m) - 2.0),
                    egui::Align2::LEFT_BOTTOM,
                    midi_name(m),
                    small.clone(),
                    TEXT_DIM,
                );
            }
            let column = ((rect.width() - 40.0) / days.len() as f32).min(70.0);
            for (i, d) in days.iter().enumerate() {
                let x = rect.left() + 46.0 + column * i as f32;
                // A day with one end only is a mark; with both, a bar.
                let draw = |ends: Ends, dx: f32, color: Color32| match (ends.low, ends.high) {
                    (Some(l), Some(h)) => {
                        p.line_segment(
                            [Pos2::new(x + dx, y(l)), Pos2::new(x + dx, y(h))],
                            Stroke::new(7.0, color),
                        );
                    }
                    (one, other) => {
                        if let Some(m) = one.or(other) {
                            p.circle_filled(Pos2::new(x + dx, y(m)), 4.5, color);
                        }
                    }
                };
                draw(d.touched, 0.0, theme::ACCENT);
                draw(d.good, 10.0, theme::GREEN);
            }
            egui::Grid::new("range-days")
                .num_columns(3)
                .spacing([28.0, 4.0])
                .show(ui, |ui| {
                    ui.label(section("Day (UTC)"));
                    ui.label(RichText::new("Touched").color(theme::ACCENT));
                    ui.label(RichText::new("Good quality").color(theme::GREEN));
                    ui.end_row();
                    for d in days.iter().rev() {
                        ui.label(&d.day);
                        ui.label(span(d.touched));
                        ui.label(span(d.good));
                        ui.end_row();
                    }
                });
        });
        ui.add_space(10.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, UserInput};

    fn app(names: &[&str]) -> VocalForgeApp {
        let db = Db::open_in_memory().unwrap();
        for n in names {
            db.create_user(&UserInput {
                name: (*n).into(),
                ..Default::default()
            })
            .unwrap();
        }
        let mut app = VocalForgeApp::with_db(Some(db), "m".into(), None);
        let first = app.users.first().map(|u| u.id);
        app.select_user(first);
        app.set_screen(Screen::Range);
        app
    }

    /// Run frames at 100 per second until the step changes.
    fn until_step_ends(app: &mut VocalForgeApp, t: &mut f32, hz: impl Fn(&Session, f32) -> f32) {
        let step = app.range_training.step;
        for _ in 0..10_000 {
            if app.range_training.step != step {
                return;
            }
            *t += 0.01;
            let session = app.range_training.session.expect("running");
            let rel = *t - app.range_training.step_t;
            let sung = hz(&session, rel);
            app.ingest(if sung > 0.0 {
                Frame::voiced(*t, sung, -20.0)
            } else {
                Frame::unvoiced(*t, -70.0)
            });
            app.tick(*t);
        }
        panic!("step {step:?} never ended");
    }

    fn follow(session: &Session, rel: f32) -> f32 {
        let secs = session.exercise.contour.secs;
        midi_to_hz(session.target_at((rel / secs).clamp(0.0, 1.0)))
    }

    #[test]
    fn a_full_session_ignores_the_cue_saves_and_resumes_per_singer() {
        let mut app = app(&["Ann", "Ben"]);
        let (ann, ben) = (app.users[0].id, app.users[1].id);
        app.range_training.chosen = Some(48);
        let mut t = 0.0;
        app.ingest(Frame::unvoiced(t, -70.0));
        app.start_range_training();
        assert_eq!(app.range_training.step, RangeStep::Cue);
        // The starting note, dead on pitch through speakers, is not the singer.
        until_step_ends(&mut app, &mut t, |s, _| s.cue_hz());
        assert!(app.range_training.frames.len() <= 1);
        while app.range_training.step != RangeStep::Summary {
            match app.range_training.step {
                RangeStep::Sing => until_step_ends(&mut app, &mut t, follow),
                _ => until_step_ends(&mut app, &mut t, |s, _| s.cue_hz()),
            }
        }
        assert_eq!(
            app.range_training.rounds.len(),
            crate::range::ROUNDS as usize
        );
        assert_eq!(app.range_training.message.as_deref(), Some("Saved."));
        assert_eq!(app.range_training.good.low, Some(42));
        // Ann carries on a little inside her furthest clean note; Ben starts fresh.
        app.range_training.reset();
        assert_eq!(app.planned_range_session().unwrap().edges().0, 44);
        app.select_user(Some(ben));
        assert_eq!(app.planned_range_session().unwrap().edges().0, 48);
        assert!(app.range_days().is_empty());
        app.select_user(Some(ann));
        assert_eq!(app.planned_range_session().unwrap().edges().0, 44);
        assert_eq!(app.range_days()[0].touched.low, Some(42));
        // One good end alone is not a range to sit inside.
        let db = app.db.as_ref().unwrap();
        let history = db.range_history(ann, SOFT_HOLD).unwrap();
        assert_eq!((history.good.low, history.good.high), (Some(42), None));
        assert_eq!(history.comfortable(), None);
    }

    #[test]
    fn stopping_saves_finished_rounds_only_and_leaving_saves_nothing() {
        let mut app = app(&["Ann"]);
        let mut t = 0.0;
        app.ingest(Frame::unvoiced(t, -70.0));
        app.start_range_training();
        app.finish_range_training();
        assert_eq!(app.range_training.step, RangeStep::Pick);
        app.start_range_training();
        until_step_ends(&mut app, &mut t, |s, _| s.cue_hz());
        until_step_ends(&mut app, &mut t, follow);
        app.set_screen(Screen::Home);
        assert!(app.range_days().is_empty());
        app.set_screen(Screen::Range);
        app.start_range_training();
        until_step_ends(&mut app, &mut t, |s, _| s.cue_hz());
        until_step_ends(&mut app, &mut t, follow);
        app.finish_range_training();
        assert_eq!(app.range_training.step, RangeStep::Summary);
        assert!(app.range_days()[0].touched.low.is_some());
    }

    fn run_session(app: &mut VocalForgeApp, t: &mut f32, hz: impl Fn(&Session, f32) -> f32) {
        app.start_range_training();
        while app.range_training.step != RangeStep::Summary {
            match app.range_training.step {
                RangeStep::Sing => until_step_ends(app, t, &hz),
                _ => until_step_ends(app, t, |s, _| s.cue_hz()),
            }
        }
    }

    #[test]
    fn a_soft_hold_ends_when_the_singer_stops_and_keeps_each_best() {
        let mut app = app(&["Ann", "Ben"]);
        let (ann, ben) = (app.users[0].id, app.users[1].id);
        app.range_training.selected = EXERCISES.iter().position(|e| e.id == SOFT_HOLD).unwrap();
        app.range_training.chosen = Some(55);
        let mut t = 0.0;
        app.ingest(Frame::unvoiced(t, -70.0));
        // Six seconds of note, then silence.
        run_session(
            &mut app,
            &mut t,
            |s, rel| {
                if rel < 6.0 { s.cue_hz() } else { 0.0 }
            },
        );
        assert_eq!(app.range_training.rounds.len(), CONTROL_ROUNDS as usize);
        assert_eq!(app.range_training.message.as_deref(), Some("Saved."));
        // Each round: the cue, 6 s of note, 2 s of quiet, the rest.
        assert!(t < 50.0, "three rounds did not wait out 20 s each: {t}");
        let best = app.best_hold().expect("a hold");
        assert!((best - 6.0).abs() < 0.3, "{best}");
        assert!(app.range_days().is_empty(), "no range recorded");
        app.range_training.reset();
        app.select_user(Some(ben));
        assert_eq!(app.best_hold(), None);
        app.select_user(Some(ann));
        assert_eq!(app.best_hold(), Some(best));
    }
}
