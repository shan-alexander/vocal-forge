//! Non-exercise screens: who's practising, home, profiles, history and settings.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Vec2,
};

use crate::app::{CALIB_SECS, Phase, ProfileForm, Screen, VocalForgeApp, day_labels, greeting};
use crate::db::{ExerciseResult, UserInput};
use crate::exercises::{ExerciseKind, VOICE_TYPES};
use crate::notes::{NoteReading, hz_to_midi, midi_name};
use crate::scope;
use crate::theme::{self, TEXT, TEXT_DIM, dim, display, section};

/// Human title for a stored exercise id.
pub(crate) fn kind_title(id: &str) -> String {
    if let Some(e) = crate::range::exercise(id) {
        return format!("Range: {}", e.contour.name);
    }
    ExerciseKind::from_id(id).map_or_else(|| id.to_owned(), |k| k.short().to_owned())
}

/// "A3" style note name for an optional frequency.
pub(crate) fn fmt_note(hz: Option<f64>) -> String {
    hz.and_then(|h| NoteReading::from_hz(h as f32))
        .map_or_else(|| "—".to_owned(), |n| n.name)
}

/// "2026-12-09T22:01:00.123Z" → "2026-12-09 22:01" (UTC as stored).
pub(crate) fn fmt_ts(ts: &str) -> String {
    ts.get(..16)
        .map_or_else(|| ts.to_owned(), |s| s.replacen('T', " ", 1))
}

/// Range description such as "C3–B4 · 1 octave + 11 semitones".
pub(crate) fn range_text(lo: f64, hi: f64) -> String {
    let semis = (hz_to_midi(hi as f32) - hz_to_midi(lo as f32))
        .round()
        .max(0.0) as i32;
    let (oct, rest) = (semis / 12, semis % 12);
    let span = match (oct, rest) {
        (0, r) => format!("{r} semitones"),
        (o, 0) => format!("{o} octave{}", if o == 1 { "" } else { "s" }),
        (o, r) => format!(
            "{o} octave{} + {r} semitone{}",
            if o == 1 { "" } else { "s" },
            if r == 1 { "" } else { "s" }
        ),
    };
    format!("{}–{} · {span}", fmt_note(Some(lo)), fmt_note(Some(hi)))
}

/// The exercise a history row is about, saying so if the demo voice sang it.
fn result_title(r: &ExerciseResult) -> String {
    let title = kind_title(&r.kind);
    match r.metrics.get("demo_input").and_then(|v| v.as_bool()) {
        Some(true) => format!("{title} (demo)"),
        _ => title.to_string(),
    }
}

/// One-line detail for a history row.
pub(crate) fn result_detail(r: &ExerciseResult) -> String {
    let m = &r.metrics;
    let s = |k: &str| m.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    if let Some(e) = crate::range::exercise(&r.kind)
        && e.direction.is_control()
    {
        let count = |k: &str| m.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        return match m.get("best_hold_secs").and_then(|v| v.as_f64()) {
            Some(secs) => format!("held {secs:.1} s"),
            None => format!("{} of {} clean", count("clean_rounds"), count("rounds")),
        };
    }
    if crate::range::exercise(&r.kind).is_some() {
        let note = |key: &str| {
            let midi = m.pointer(key).and_then(|v| v.as_i64())?;
            Some(crate::notes::midi_name(midi as i32))
        };
        let touched: Vec<String> = ["/touched/low", "/touched/high"]
            .iter()
            .filter_map(|k| note(k))
            .collect();
        if touched.is_empty() {
            return String::new();
        }
        return format!("reached {}", touched.join(" and "));
    }
    match ExerciseKind::from_id(&r.kind) {
        Some(ExerciseKind::PitchRange) => match (s("lowest_note"), s("highest_note")) {
            (Some(a), Some(b)) => format!("{a} to {b}"),
            _ => String::new(),
        },
        Some(ExerciseKind::LipTrill) => s("contour").unwrap_or_default(),
        Some(ExerciseKind::PitchMatch) => {
            let hits = m.pointer("/result/hits").and_then(|v| v.as_u64());
            let n = m
                .pointer("/result/rounds")
                .and_then(|v| v.as_array())
                .map(Vec::len);
            match (hits, n) {
                (Some(h), Some(n)) => format!("{h}/{n} notes matched"),
                _ => String::new(),
            }
        }
        Some(ExerciseKind::Breathing) => m
            .pointer("/result/longest_secs")
            .and_then(|v| v.as_f64())
            .map_or_else(String::new, |x| format!("longest hiss {x:.1} s")),
        _ => s("target_note")
            .map(|n| format!("on {n}"))
            .unwrap_or_default(),
    }
}

/// A result's score as text, coloured by how good it is.
fn score_text(r: &ExerciseResult) -> RichText {
    match r.metrics.get("overall_score").and_then(|v| v.as_f64()) {
        Some(s) => RichText::new(format!("{s:.0}"))
            .strong()
            .color(theme::score_color(s as f32)),
        None => dim("—"),
    }
}

/// Recent results as a table, for a wide window.
fn recent_table(ui: &mut egui::Ui, results: &[ExerciseResult]) {
    egui::Grid::new("recent")
        .num_columns(5)
        .spacing([22.0, 8.0])
        .striped(true)
        .show(ui, |ui| {
            for h in ["When (UTC)", "Exercise", "Score", "Done", "Details"] {
                ui.label(section(h));
            }
            ui.end_row();
            for r in results {
                ui.label(fmt_ts(&r.created_at));
                ui.label(result_title(r));
                ui.label(score_text(r));
                ui.label(if r.completed {
                    RichText::new("yes").color(theme::GREEN)
                } else {
                    dim("partly")
                });
                ui.label(dim(result_detail(r)));
                ui.end_row();
            }
        });
}

/// Recent results as two or three lines each, for a narrow window: the same facts as
/// [`recent_table`], with nothing past the edge.
fn recent_list(ui: &mut egui::Ui, results: &[ExerciseResult]) {
    for (i, r) in results.iter().enumerate() {
        if i > 0 {
            ui.separator();
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(result_title(r)).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(score_text(r));
            });
        });
        let when = fmt_ts(&r.created_at);
        let partly = if r.completed { "" } else { " · partly done" };
        ui.label(dim(format!("{when} UTC{partly}")));
        let detail = result_detail(r);
        if !detail.is_empty() {
            ui.label(dim(detail));
        }
    }
}

impl VocalForgeApp {
    // ---- who's practising -------------------------------------------------------------

    pub(crate) fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Vocal Forge").size(48.0).strong().color(TEXT));
            ui.label(
                RichText::new("Warm up. Find your range. Watch your voice grow.")
                    .size(17.0)
                    .color(TEXT_DIM),
            );
        });
        ui.add_space(26.0);
        if self.db.is_none() {
            ui.vertical_centered(|ui| {
                ui.colored_label(
                    theme::CORAL,
                    "The database is unavailable, so profiles can't be stored.",
                )
            });
            return;
        }
        if self.users.is_empty() {
            self.onboarding(ui);
            return;
        }
        ui.vertical_centered(|ui| ui.label(display("Who's practising?", 26.0)));
        ui.add_space(14.0);
        let users = self.users.clone();
        let mut chosen = None;
        let mut add = false;
        let per_row = (((ui.available_width() + 16.0) / 176.0) as usize).max(1);
        let total = users.len() + 1;
        let row_w = per_row.min(total) as f32 * 176.0 - 16.0;
        ui.vertical_centered(|ui| {
            ui.set_max_width(row_w);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(16.0, 16.0);
                for u in &users {
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(160.0, 190.0), Sense::click());
                    let hot = resp.hovered();
                    let p = ui.painter();
                    p.rect_filled(
                        rect,
                        CornerRadius::same(16),
                        if hot { theme::CARD_HI } else { theme::CARD },
                    );
                    p.rect_stroke(
                        rect,
                        CornerRadius::same(16),
                        Stroke::new(
                            1.5,
                            if hot {
                                theme::avatar_color(u.id)
                            } else {
                                theme::STROKE
                            },
                        ),
                        StrokeKind::Inside,
                    );
                    let c = Pos2::new(rect.center().x, rect.top() + 70.0);
                    p.circle_filled(c, 42.0, theme::alpha(theme::avatar_color(u.id), 50));
                    p.circle_filled(c, 34.0, theme::avatar_color(u.id));
                    let initial = u
                        .name
                        .chars()
                        .next()
                        .map_or('?', |c| c.to_ascii_uppercase());
                    p.text(
                        c,
                        Align2::CENTER_CENTER,
                        initial,
                        FontId::proportional(36.0),
                        Color32::from_rgb(0x10, 0x10, 0x28),
                    );
                    p.text(
                        Pos2::new(rect.center().x, rect.top() + 134.0),
                        Align2::CENTER_CENTER,
                        &u.name,
                        FontId::proportional(19.0),
                        TEXT,
                    );
                    p.text(
                        Pos2::new(rect.center().x, rect.top() + 158.0),
                        Align2::CENTER_CENTER,
                        u.voice_type.as_deref().unwrap_or("voice type not set"),
                        FontId::proportional(13.0),
                        TEXT_DIM,
                    );
                    if resp.clicked() {
                        chosen = Some(u.id);
                    }
                }
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(160.0, 190.0), Sense::click());
                let p = ui.painter();
                p.rect_stroke(
                    rect,
                    CornerRadius::same(16),
                    Stroke::new(
                        1.5,
                        if resp.hovered() {
                            theme::ACCENT
                        } else {
                            theme::STROKE
                        },
                    ),
                    StrokeKind::Inside,
                );
                p.text(
                    Pos2::new(rect.center().x, rect.top() + 78.0),
                    Align2::CENTER_CENTER,
                    "+",
                    FontId::proportional(52.0),
                    theme::ACCENT,
                );
                p.text(
                    Pos2::new(rect.center().x, rect.top() + 134.0),
                    Align2::CENTER_CENTER,
                    "New singer",
                    FontId::proportional(17.0),
                    TEXT_DIM,
                );
                add = resp.clicked();
            });
        });
        if let Some(id) = chosen {
            self.select_user(Some(id));
            self.set_screen(Screen::Home);
        }
        if add {
            self.form = ProfileForm::default();
            self.set_screen(Screen::Profiles);
        }
    }

    fn onboarding(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.set_max_width(440.0);
            theme::card(ui, Some(theme::ACCENT), |ui| {
                ui.set_width(ui.available_width());
                ui.label(display("Let's set you up", 24.0));
                ui.label(dim("Your name keeps your progress, streaks and microphone calibration separate from anyone else who uses this computer."));
                ui.add_space(8.0);
                let entered = self.profile_fields(ui);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if theme::primary_button(ui, "Let's go").clicked() || entered {
                        self.submit_form();
                        if self.current_user.is_some() {
                            self.set_screen(Screen::Home);
                        }
                    }
                    if theme::quiet_button(ui, "Look around first").clicked() {
                        self.set_screen(Screen::Home);
                    }
                });
                if let Some(e) = &self.form.error {
                    ui.colored_label(theme::CORAL, e);
                }
            });
        });
    }

    // ---- home --------------------------------------------------------------------------

    pub(crate) fn home_screen(&mut self, ui: &mut egui::Ui) {
        let Some(data) = self.home_data() else {
            ui.add_space(30.0);
            theme::card(ui, Some(theme::ACCENT), |ui| {
                ui.label(display("Welcome to Vocal Forge", 26.0));
                ui.label(dim("Choose who's practising to track progress, streaks and calibration. You can try any exercise without a profile, but results won't be saved."));
                ui.horizontal(|ui| {
                    if theme::primary_button(ui, "Choose a singer").clicked() {
                        self.set_screen(Screen::Welcome);
                    }
                });
            });
            ui.add_space(16.0);
            self.range_training_banner(ui);
            ui.add_space(8.0);
            self.exercise_grid(ui, None);
            return;
        };
        let name = self.user().map(|u| u.name.clone()).unwrap_or_default();
        let plan_done = ExerciseKind::DAILY_PLAN
            .iter()
            .filter(|k| data.done_today.iter().any(|d| d == k.id()))
            .count();
        let plan_total = ExerciseKind::DAILY_PLAN.len();
        ui.label(display(format!("{}, {name}", greeting(data.hour)), 34.0));
        let line = if plan_done == plan_total {
            "Warm-up complete. Beautiful work — try Pitch match for a bonus round.".to_owned()
        } else if data.streaks.current > 0 && !data.streaks.done_today {
            format!(
                "Keep your {}-day streak alive: {} warm-up{} to go today.",
                data.streaks.current,
                plan_total - plan_done,
                if plan_total - plan_done == 1 { "" } else { "s" }
            )
        } else if data.streaks.current > 0 {
            format!(
                "{}-day streak. {} of {plan_total} warm-ups done today.",
                data.streaks.current, plan_done
            )
        } else {
            "Let's start a streak today: four short exercises, about ten minutes.".to_owned()
        };
        ui.label(RichText::new(line).size(16.0).color(TEXT_DIM));
        ui.add_space(12.0);

        theme::two_up(ui, |ui, part| match part {
            0 => self.plan_card(ui, &data, plan_done),
            _ => self.week_card(ui, &data),
        });
        ui.add_space(8.0);
        self.range_training_banner(ui);
        ui.add_space(8.0);
        ui.label(section("Exercises"));
        self.exercise_grid(ui, Some(&data));
        ui.add_space(8.0);
        ui.label(section("Your vocal range"));
        self.range_card(ui, &data);
        ui.add_space(20.0);
    }

    fn plan_card(&mut self, ui: &mut egui::Ui, data: &crate::app::HomeData, done: usize) {
        theme::card(ui, Some(theme::ACCENT), |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(250.0);
            ui.horizontal(|ui| {
                ui.label(section("Today's warm-up"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    theme::chip(
                        ui,
                        &format!("{done}/{} done", ExerciseKind::DAILY_PLAN.len()),
                        if done == ExerciseKind::DAILY_PLAN.len() {
                            theme::GREEN
                        } else {
                            theme::ACCENT
                        },
                    );
                });
            });
            let next = ExerciseKind::DAILY_PLAN
                .iter()
                .copied()
                .find(|k| !data.done_today.iter().any(|d| d == k.id()));
            let time = ui.input(|i| i.time);
            for k in ExerciseKind::DAILY_PLAN {
                let finished = data.done_today.iter().any(|d| d == k.id());
                let (rect, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::click());
                let p = ui.painter();
                if resp.hovered() {
                    p.rect_filled(
                        rect,
                        CornerRadius::same(10),
                        theme::alpha(theme::CARD_HI, 160),
                    );
                }
                let icon = Rect::from_min_size(
                    rect.left_center() - Vec2::new(-6.0, 17.0),
                    Vec2::splat(34.0),
                );
                theme::paint_icon(p, icon, k, theme::kind_color(k), time);
                p.text(
                    Pos2::new(icon.right() + 12.0, rect.center().y - 7.0),
                    Align2::LEFT_CENTER,
                    k.title().split(" (").next().unwrap_or(k.short()),
                    FontId::proportional(16.0),
                    if finished { TEXT_DIM } else { TEXT },
                );
                p.text(
                    Pos2::new(icon.right() + 12.0, rect.center().y + 11.0),
                    Align2::LEFT_CENTER,
                    k.short(),
                    FontId::proportional(12.5),
                    TEXT_DIM,
                );
                let c = Pos2::new(rect.right() - 20.0, rect.center().y);
                if finished {
                    p.circle_filled(c, 11.0, theme::GREEN);
                    p.line_segment(
                        [c + Vec2::new(-5.0, 0.0), c + Vec2::new(-1.5, 4.0)],
                        Stroke::new(2.6, Color32::from_rgb(0x10, 0x20, 0x18)),
                    );
                    p.line_segment(
                        [c + Vec2::new(-1.5, 4.0), c + Vec2::new(5.5, -4.5)],
                        Stroke::new(2.6, Color32::from_rgb(0x10, 0x20, 0x18)),
                    );
                } else if Some(k) == next {
                    p.circle_filled(c, 11.0, theme::alpha(theme::ACCENT, 60));
                    p.circle_stroke(c, 11.0, Stroke::new(2.0, theme::ACCENT));
                } else {
                    p.circle_stroke(c, 11.0, Stroke::new(1.5, theme::STROKE));
                }
                if resp.clicked() {
                    self.set_screen(Screen::Exercise(k));
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let (label, target) = match next {
                    Some(k) => ("Start warm-up", k),
                    None => ("Bonus: pitch match", ExerciseKind::PitchMatch),
                };
                if theme::primary_button(ui, label).clicked() {
                    self.set_screen(Screen::Exercise(target));
                }
            });
        });
    }

    fn week_card(&mut self, ui: &mut egui::Ui, data: &crate::app::HomeData) {
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(250.0);
            ui.label(section("Streak"));
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(54.0, 64.0), Sense::hover());
                let lit = data.streaks.current > 0;
                let color = if lit { theme::GOLD } else { theme::STROKE };
                let wobble = if lit {
                    1.0 + 0.04 * (ui.input(|i| i.time) as f32 * 5.0).sin()
                } else {
                    1.0
                };
                theme::paint_flame(
                    ui.painter(),
                    rect.center(),
                    54.0 * wobble,
                    if lit { theme::CORAL } else { color },
                );
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(data.streaks.current.to_string())
                            .size(42.0)
                            .strong(),
                    );
                    ui.label(dim(if data.streaks.current == 1 {
                        "day in a row"
                    } else {
                        "days in a row"
                    }));
                });
                ui.add_space(14.0);
                ui.vertical(|ui| {
                    ui.add_space(14.0);
                    ui.label(dim(format!(
                        "Best: {} day{}",
                        data.streaks.best,
                        if data.streaks.best == 1 { "" } else { "s" }
                    )));
                    ui.label(if data.streaks.done_today {
                        RichText::new("Done for today").color(theme::GREEN)
                    } else {
                        dim("Not yet today")
                    });
                });
            });
            ui.add_space(10.0);
            ui.label(section("This week"));
            let labels = day_labels(data.weekday, data.week.len());
            theme::bar_chart(
                ui,
                &data.week,
                &labels,
                Vec2::new(ui.available_width(), 96.0),
                theme::ACCENT,
            );
        });
    }

    fn exercise_grid(&mut self, ui: &mut egui::Ui, data: Option<&crate::app::HomeData>) {
        let w = ui.available_width();
        // One card across a phone needs less height for its text.
        let (cols, card_h) = match w {
            _ if theme::is_phone(ui) => (1, 150.0),
            _ if w >= 900.0 => (3, 178.0),
            _ => (2, 178.0),
        };
        let gap = 14.0;
        let card_w = (w - gap * (cols as f32 - 1.0)) / cols as f32;
        let time = ui.input(|i| i.time);
        let mut open = None;
        for chunk in ExerciseKind::ALL.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &k in chunk {
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                    let color = theme::kind_color(k);
                    let hot = resp.hovered();
                    let lift = ui
                        .ctx()
                        .animate_bool_with_time(resp.id.with("hot"), hot, 0.12);
                    let rect = rect.translate(Vec2::new(0.0, -3.0 * lift));
                    let p = ui.painter();
                    p.rect_filled(
                        rect,
                        CornerRadius::same(14),
                        theme::mix(theme::CARD, theme::CARD_HI, lift),
                    );
                    p.rect_stroke(
                        rect,
                        CornerRadius::same(14),
                        Stroke::new(1.0 + lift, theme::mix(theme::STROKE, color, lift)),
                        StrokeKind::Inside,
                    );
                    theme::paint_icon(
                        p,
                        Rect::from_min_size(rect.min + Vec2::new(14.0, 14.0), Vec2::splat(46.0)),
                        k,
                        color,
                        time,
                    );
                    p.text(
                        rect.min + Vec2::new(70.0, 28.0),
                        Align2::LEFT_CENTER,
                        k.short(),
                        FontId::proportional(19.0),
                        TEXT,
                    );
                    let done = data.is_some_and(|d| d.done_today.iter().any(|x| x == k.id()));
                    if done {
                        theme::chip_at(
                            p,
                            rect.min + Vec2::new(70.0, 50.0),
                            "done today",
                            theme::GREEN,
                        );
                    }
                    let galley = p.layout(
                        k.summary().to_owned(),
                        FontId::proportional(13.5),
                        TEXT_DIM,
                        rect.width() - 28.0,
                    );
                    p.galley(rect.min + Vec2::new(14.0, 70.0), galley, TEXT_DIM);
                    let spark = Rect::from_min_size(
                        Pos2::new(rect.left() + 14.0, rect.bottom() - 36.0),
                        Vec2::new(rect.width() - 110.0, 24.0),
                    );
                    let hist: Vec<f64> = data
                        .and_then(|d| d.spark.get(k.id()))
                        .cloned()
                        .unwrap_or_default();
                    // A child ui, not `scope_builder`: that would move the row's layout cursor.
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(spark));
                    theme::sparkline(&mut child, &hist, spark.size(), color);
                    let best = data.and_then(|d| d.best.get(k.id()));
                    let (txt, col) = match (best, k) {
                        (Some(b), _) => (format!("Best {b:.0}"), theme::score_color(*b as f32)),
                        (None, ExerciseKind::PitchRange) => ("Map it".to_owned(), TEXT_DIM),
                        _ => ("New".to_owned(), TEXT_DIM),
                    };
                    ui.painter().text(
                        Pos2::new(rect.right() - 14.0, rect.bottom() - 24.0),
                        Align2::RIGHT_CENTER,
                        txt,
                        FontId::proportional(15.0),
                        col,
                    );
                    if resp.clicked() {
                        open = Some(k);
                    }
                }
            });
            ui.add_space(gap - 8.0);
        }
        if let Some(k) = open {
            self.set_screen(Screen::Exercise(k));
        }
    }

    fn range_training_banner(&mut self, ui: &mut egui::Ui) {
        theme::card(ui, Some(theme::TEAL), |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if theme::primary_button(ui, "Range training").clicked() {
                    self.set_screen(Screen::Range);
                }
                ui.label(dim(
                    "Low and high notes, a semitone at a time, from where you left off.",
                ));
            });
        });
    }

    fn range_card(&mut self, ui: &mut egui::Ui, data: &crate::app::HomeData) {
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            let range = match data.range {
                (Some(lo), Some(hi)) if hi > lo => Some((lo, hi)),
                _ => None,
            };
            ui.horizontal_wrapped(|ui| match range {
                Some((lo, hi)) => {
                    ui.label(RichText::new(range_text(lo, hi)).size(18.0).strong());
                }
                None => {
                    ui.label(dim("Your range isn't mapped yet."));
                    if theme::quiet_button(ui, "Map my range").clicked() {
                        self.set_screen(Screen::Exercise(ExerciseKind::PitchRange));
                    }
                }
            });
            // With range-training history, show both ranges; otherwise the
            // Pitch range measurement on its own.
            if !self.range_totals_strip(ui) {
                theme::piano_strip(
                    ui,
                    (36, 84),
                    range.map(|(a, b)| (hz_to_midi(a as f32), hz_to_midi(b as f32))),
                    None,
                    64.0,
                );
            }
        });
    }

    // ---- profiles ----------------------------------------------------------------------

    /// Name / voice type / notes inputs shared by onboarding and the profile
    /// editor. Returns `true` when Enter was pressed in the name box.
    pub(crate) fn profile_fields(&mut self, ui: &mut egui::Ui) -> bool {
        let mut entered = false;
        // Room for the labels beside the boxes.
        let field_w = (ui.available_width() - 92.0).clamp(120.0, 240.0);
        egui::Grid::new("profile-form")
            .num_columns(2)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                ui.label("Name");
                let name = ui.add(
                    egui::TextEdit::singleline(&mut self.form.name)
                        .id(egui::Id::unique("profile-name"))
                        .hint_text("What should we call you?")
                        .desired_width(field_w),
                );
                entered = name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.end_row();
                ui.label("Voice type");
                egui::ComboBox::from_id_salt("voice-type")
                    .selected_text(self.form.voice_type.as_deref().unwrap_or("Not sure"))
                    .width(field_w)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.form.voice_type, None, "Not sure");
                        for (v, m) in VOICE_TYPES {
                            ui.selectable_value(
                                &mut self.form.voice_type,
                                Some(v.to_owned()),
                                format!("{v} (starts around {})", midi_name(m)),
                            );
                        }
                    });
                ui.end_row();
                ui.label("Notes");
                ui.add(
                    egui::TextEdit::multiline(&mut self.form.notes)
                        .desired_rows(2)
                        .desired_width(field_w),
                );
                ui.end_row();
            });
        entered
    }

    pub(crate) fn profiles(&mut self, ui: &mut egui::Ui) {
        ui.label(display("Singers", 32.0));
        if self.db.is_none() {
            ui.colored_label(
                theme::CORAL,
                "The database is unavailable, so profiles can't be stored.",
            );
            return;
        }
        ui.add_space(6.0);
        let phone = theme::is_phone(ui);
        let mut start_editing = false;
        theme::two_up(ui, |ui, part| match part {
            0 => start_editing = self.singer_cards(ui),
            _ => {
                // On a phone the form can be below the screen when Edit is tapped.
                if phone && start_editing {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                self.singer_form(ui);
            }
        });
    }

    /// One card per singer. Returns `true` when Edit was pressed.
    fn singer_cards(&mut self, ui: &mut egui::Ui) -> bool {
        let mut start_editing = false;
        if self.users.is_empty() {
            ui.label(dim("No profiles yet. Create the first one here."));
        }
        let users = self.users.clone();
        for u in &users {
            let current = self.current_user == Some(u.id);
            theme::card(ui, current.then_some(theme::avatar_color(u.id)), |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    theme::avatar(ui, u.id, &u.name, 46.0);
                    ui.vertical(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(&u.name).size(19.0).strong());
                            if current {
                                theme::chip(ui, "practising now", theme::GREEN);
                            }
                        });
                        ui.label(dim(u
                            .voice_type
                            .clone()
                            .unwrap_or_else(|| "voice type not set".into())));
                        if let Some(n) = u.notes.as_deref().filter(|n| !n.is_empty()) {
                            ui.label(RichText::new(n).italics().color(TEXT_DIM));
                        }
                        let cal = match (u.gate_db, &u.calibrated_at) {
                            (Some(g), Some(at)) => {
                                format!("Mic calibrated: gate {g:.0} dB ({})", fmt_ts(at))
                            }
                            _ => "Mic not calibrated".to_owned(),
                        };
                        ui.label(RichText::new(cal).small().color(TEXT_DIM));
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    if !current
                        && theme::primary_button(ui, &format!("Practise as {}", u.name)).clicked()
                    {
                        self.select_user(Some(u.id));
                        self.set_screen(Screen::Home);
                    }
                    if theme::quiet_button(ui, "Edit").clicked() {
                        start_editing = true;
                        self.form = ProfileForm {
                            editing: Some(u.id),
                            name: u.name.clone(),
                            voice_type: u.voice_type.clone(),
                            notes: u.notes.clone().unwrap_or_default(),
                            error: None,
                        };
                    }
                    if self.confirm_delete == Some(u.id) {
                        ui.colored_label(theme::CORAL, "Delete profile and all history?");
                        if ui.button("Yes, delete").clicked() {
                            self.delete_user(u.id);
                        }
                        if ui.button("Cancel").clicked() {
                            self.confirm_delete = None;
                        }
                    } else if theme::quiet_button(ui, "Delete").clicked() {
                        self.confirm_delete = Some(u.id);
                    }
                });
            });
            ui.add_space(4.0);
        }
        start_editing
    }

    /// The form that creates a singer or edits one.
    fn singer_form(&mut self, ui: &mut egui::Ui) {
        let editing = self.form.editing;
        theme::card(ui, Some(theme::ACCENT), |ui| {
            ui.set_width(ui.available_width());
            ui.label(display(
                if editing.is_some() {
                    "Edit singer"
                } else {
                    "New singer"
                },
                22.0,
            ));
            ui.add_space(4.0);
            let entered = self.profile_fields(ui);
            ui.horizontal(|ui| {
                if theme::primary_button(
                    ui,
                    if editing.is_some() {
                        "Save changes"
                    } else {
                        "Create profile"
                    },
                )
                .clicked()
                    || entered
                {
                    self.submit_form();
                    // A new singer is picked: go straight to practising.
                    if editing.is_none() && self.form.error.is_none() {
                        self.set_screen(Screen::Home);
                    }
                }
                if editing.is_some() && theme::quiet_button(ui, "Cancel").clicked() {
                    self.form = ProfileForm::default();
                }
            });
            if let Some(e) = &self.form.error {
                ui.colored_label(theme::CORAL, e);
            }
        });
    }

    pub(crate) fn submit_form(&mut self) {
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
                self.home = None;
            }
            Err(e) => self.form.error = Some(format!("{e:#}")),
        }
    }

    pub(crate) fn delete_user(&mut self, id: i64) {
        self.confirm_delete = None;
        if self.current_user == Some(id) {
            // The session is deleted by the cascade; just forget it.
            self.session_id = None;
            self.current_user = None;
            self.cancel_attempts();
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
        self.home = None;
        self.reload_users();
        if self.current_user.is_none() && self.screen != Screen::Profiles {
            self.screen = Screen::Welcome;
        }
    }

    // ---- history -----------------------------------------------------------------------

    pub(crate) fn history_screen(&mut self, ui: &mut egui::Ui) {
        ui.label(display("Progress", 32.0));
        let Some(user) = self.user().cloned() else {
            ui.label(dim("Pick or create a profile to see its history."));
            return;
        };
        if self
            .history
            .as_ref()
            .is_none_or(|(id, _, _)| *id != user.id)
            && let Some(db) = &self.db
        {
            match (db.user_stats(user.id), db.recent_results(user.id, 40)) {
                (Ok(s), Ok(r)) => self.history = Some((user.id, s, r)),
                (Err(e), _) | (_, Err(e)) => {
                    ui.colored_label(theme::CORAL, format!("Could not load history: {e:#}"));
                    return;
                }
            }
        }
        let Some((_, stats, results)) = self.history.clone() else {
            ui.label(dim("History is unavailable."));
            return;
        };
        let data = self.home_data().unwrap_or_default();
        ui.label(dim(format!(
            "{} · only {}'s results are shown",
            user.voice_type.as_deref().unwrap_or("voice type not set"),
            user.name
        )));
        if ui
            .button("Copy results as CSV")
            .on_hover_text("Every result, oldest first, ready to paste into a spreadsheet")
            .clicked()
            && let Some(db) = &self.db
        {
            match db.progress_csv(user.id) {
                Ok(csv) => {
                    let rows = csv.lines().count().saturating_sub(1);
                    ui.ctx().copy_text(csv);
                    self.status = Some(format!("Copied {rows} results as CSV"));
                }
                Err(e) => self.status = Some(format!("Could not export results: {e:#}")),
            }
        }
        ui.add_space(8.0);
        let totals = [
            (
                stats.sessions.to_string(),
                "practice sessions",
                theme::ACCENT,
            ),
            (stats.results.to_string(), "exercises logged", theme::TEAL),
            (
                format!("{}", data.streaks.current),
                "day streak",
                theme::CORAL,
            ),
            (format!("{}", data.streaks.best), "best streak", theme::GOLD),
        ];
        // Two by two in a narrow window, otherwise in one row.
        let phone = theme::is_phone(ui);
        let narrow = ui.available_width() < 800.0;
        let (per_row, card_w) = if narrow {
            // Less the gap, and each card's inner margin and outline.
            let gap = ui.spacing().item_spacing.x;
            (2, (ui.available_width() - gap) / 2.0 - 34.0)
        } else {
            (4, 150.0)
        };
        for row in totals.chunks(per_row) {
            ui.horizontal(|ui| {
                for (value, label, color) in row {
                    theme::card(ui, None, |ui| {
                        ui.set_min_width(card_w);
                        let row = if narrow {
                            egui::Layout::top_down(egui::Align::Min)
                        } else {
                            *ui.layout()
                        };
                        ui.with_layout(row, |ui| {
                            ui.label(RichText::new(value).size(30.0).strong().color(*color));
                            ui.label(dim(*label));
                        });
                    });
                }
            });
        }
        ui.add_space(10.0);
        self.range_history_card(ui);
        ui.label(section("By exercise"));
        for k in ExerciseKind::ALL {
            let kstats = stats.by_kind.iter().find(|s| s.kind == k.id());
            theme::card(ui, None, |ui| {
                ui.set_width(ui.available_width());
                let hist = data.spark.get(k.id()).cloned().unwrap_or_default();
                let color = theme::kind_color(k);
                // On a phone the text wraps beside the score and the trend goes
                // below them; otherwise all of it is one row.
                let gaps = 2.0 * ui.spacing().item_spacing.x;
                let text_w = (ui.available_width() - 44.0 - 56.0 - gaps).max(60.0);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                    theme::paint_icon(ui.painter(), rect, k, color, 0.0);
                    ui.vertical(|ui| {
                        if phone {
                            ui.set_width(text_w);
                        } else {
                            ui.set_min_width(190.0);
                        }
                        ui.label(RichText::new(k.title()).size(16.0).strong());
                        match kstats {
                            Some(s) => ui.label(dim(format!(
                                "{} attempts · {} completed · last {} UTC",
                                s.attempts,
                                s.completed,
                                fmt_ts(&s.last_at)
                            ))),
                            None => ui.label(dim("not tried yet")),
                        };
                    });
                    if !phone {
                        ui.add_space(10.0);
                        let w = (ui.available_width() - 90.0).max(60.0);
                        theme::sparkline(ui, &hist, Vec2::new(w, 38.0), color);
                    }
                    if let Some(b) = data.best.get(k.id()) {
                        theme::score_ring(ui, &format!("hist-{}", k.id()), *b as f32, 56.0);
                    }
                });
                if phone && !hist.is_empty() {
                    theme::sparkline(ui, &hist, Vec2::new(ui.available_width(), 30.0), color);
                }
            });
        }
        ui.add_space(8.0);
        ui.label(section("Range map"));
        self.range_card(ui, &data);
        ui.add_space(8.0);
        ui.label(section("Recent results"));
        if results.is_empty() {
            ui.label(dim(
                "Nothing logged yet: complete an exercise and it will show up here.",
            ));
        } else {
            theme::card(ui, None, |ui| {
                ui.set_width(ui.available_width());
                if narrow {
                    recent_list(ui, &results);
                } else {
                    recent_table(ui, &results);
                }
            });
        }
        ui.add_space(20.0);
    }

    // ---- settings ----------------------------------------------------------------------

    pub(crate) fn settings(&mut self, ui: &mut egui::Ui) {
        ui.label(display("Settings", 32.0));
        ui.add_space(6.0);
        theme::two_up(ui, |ui, part| match part {
            0 => {
                self.mic_card(ui);
                self.calibration_card(ui);
            }
            _ => {
                self.speaker_card(ui);
                self.about_card(ui);
            }
        });
        ui.add_space(20.0);
    }

    fn mic_card(&mut self, ui: &mut egui::Ui) {
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            ui.label(section("Microphone"));
            let current = self.input_device.clone();
            let mut pick: Option<Option<String>> = None;
            ui.horizontal(|ui| {
                // Leave room for the Refresh button.
                let w = (ui.available_width() - 104.0).clamp(120.0, 260.0);
                egui::ComboBox::from_id_salt("input-device")
                    .selected_text(current.clone().unwrap_or_else(|| "System default".into()))
                    .truncate()
                    .width(w)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(current.is_none(), "System default")
                            .clicked()
                        {
                            pick = Some(None);
                        }
                        for d in &self.input_devices {
                            if ui
                                .selectable_label(current.as_deref() == Some(d.as_str()), d)
                                .clicked()
                            {
                                pick = Some(Some(d.clone()));
                            }
                        }
                    });
                if theme::quiet_button(ui, "Refresh").clicked() {
                    self.refresh_devices();
                }
            });
            if let Some(p) = pick {
                self.save_setting("input_device", p.as_deref());
                self.input_device = p;
                self.open_mic();
            }
            self.input_status(ui);
            ui.add_space(4.0);
            let db = self.latest.map_or(-100.0, |f| f.db);
            scope::level_meter(ui, db, Some(self.gate_db()), ui.available_width());
            ui.label(dim("Speak or hum: the bar should move well past the red gate tick. The gate is what the app treats as 'your voice' versus room noise."));
        });
    }

    /// Microphone state and the demo-voice switch.
    pub(crate) fn input_status(&mut self, ui: &mut egui::Ui) {
        if self.input_pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Opening the microphone…");
            });
            return;
        }
        let msg = self.input_message.clone();
        match (&self.input, msg) {
            (Some(i), None) => {
                let demo = i.is_demo();
                let label = i.label();
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(if demo { theme::GOLD } else { theme::GREEN }, label);
                    if demo {
                        if theme::quiet_button(ui, "Use the microphone").clicked() {
                            self.open_mic();
                        }
                    } else if theme::quiet_button(ui, "Use the demo voice instead").clicked() {
                        self.use_demo_input();
                    }
                });
            }
            (_, m) => {
                theme::card(ui, Some(theme::CORAL), |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Microphone unavailable")
                            .strong()
                            .color(theme::CORAL),
                    );
                    if let Some(m) = &m {
                        ui.label(m);
                    }
                    ui.label(dim("Check that a microphone is connected and allowed, then retry. The demo voice lets you see how each exercise works."));
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, "Retry").clicked() {
                            self.open_mic();
                        }
                        if theme::quiet_button(ui, "Use the demo voice").clicked() {
                            self.use_demo_input();
                        }
                    });
                });
            }
        }
    }

    fn calibration_card(&mut self, ui: &mut egui::Ui) {
        theme::card(ui, Some(theme::TEAL), |ui| {
            ui.set_width(ui.available_width());
            ui.label(section("Calibrate for your room"));
            ui.label(dim("Stay quiet for a few seconds. The app measures your room's noise and sets a loudness gate just above it, so fans and hum aren't mistaken for your voice."));
            match &self.user() {
                Some(u) => {
                    ui.label(
                        RichText::new(match (u.gate_db, &u.calibrated_at) {
                            (Some(g), Some(at)) => {
                                format!(
                                    "{}: gate at {g:.0} dB (measured {} UTC)",
                                    u.name,
                                    fmt_ts(at)
                                )
                            }
                            _ => format!(
                                "{}: not calibrated (default gate {:.0} dB)",
                                u.name,
                                crate::scoring::DEFAULT_GATE_DB
                            ),
                        })
                        .small()
                        .color(TEXT_DIM),
                    );
                }
                None => {
                    ui.label(
                        RichText::new(
                            "No singer selected: a calibration applies to this session only.",
                        )
                        .small()
                        .color(theme::GOLD),
                    );
                }
            }
            let phase = self.calib.att.phase;
            if self.is_demo() && phase != Phase::Done {
                ui.label(dim(
                    "Demo voice: this shows how measuring works, but nothing is saved.",
                ));
            }
            let now = self.now();
            match phase {
                Phase::Idle | Phase::Done => {
                    ui.horizontal_wrapped(|ui| {
                        let go = ui.add_enabled(
                            self.can_start(),
                            egui::Button::new(
                                RichText::new(if phase == Phase::Done {
                                    "Measure again"
                                } else {
                                    "Measure the room"
                                })
                                .strong()
                                .color(Color32::from_rgb(0x10, 0x10, 0x28)),
                            )
                            .fill(theme::TEAL)
                            .min_size(Vec2::new(0.0, 36.0)),
                        );
                        if go.clicked() {
                            self.start_calibration();
                        }
                        if theme::quiet_button(ui, "Reset to default").clicked() {
                            self.clear_calibration();
                        }
                    });
                    if !self.can_start() {
                        ui.label(
                            RichText::new("Waiting for the microphone…")
                                .small()
                                .color(theme::GOLD),
                        );
                    }
                }
                Phase::CountIn => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Get ready and stay quiet…");
                    });
                }
                Phase::Running => {
                    let frac = (self.calib.att.elapsed(now) / CALIB_SECS).clamp(0.0, 1.0);
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .fill(theme::TEAL)
                            .text("Listening to the room…")
                            .animate(true),
                    );
                    if theme::quiet_button(ui, "Cancel").clicked() {
                        self.cancel_attempts();
                    }
                }
            }
            if let Some(c) = self.calib.result {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    for (v, l) in [
                        (format!("{:.0} dB", c.noise_floor_db), "noise floor"),
                        (format!("{:.0} dB", c.gate_db), "voicing gate"),
                    ] {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(v).size(24.0).strong().color(theme::TEAL));
                            ui.label(dim(l));
                        });
                        ui.add_space(18.0);
                    }
                });
                if c.peak_db > -45.0 {
                    ui.label(RichText::new("The room is fairly noisy; a quieter spot or a closer microphone will give cleaner results.").small().color(theme::GOLD));
                }
            }
            if let Some(m) = &self.calib.message {
                ui.label(RichText::new(m).small().color(TEXT_DIM));
            }
        });
    }

    fn speaker_card(&mut self, ui: &mut egui::Ui) {
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            ui.label(section("Reference tone output"));
            let current = self.output_device.clone();
            let mut pick: Option<Option<String>> = None;
            egui::ComboBox::from_id_salt("output-device")
                .selected_text(current.clone().unwrap_or_else(|| "System default".into()))
                .truncate()
                .width(ui.available_width().min(260.0))
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(current.is_none(), "System default")
                        .clicked()
                    {
                        pick = Some(None);
                    }
                    for d in &self.output_devices {
                        if ui
                            .selectable_label(current.as_deref() == Some(d.as_str()), d)
                            .clicked()
                        {
                            pick = Some(Some(d.clone()));
                        }
                    }
                });
            if let Some(p) = pick {
                self.save_setting("output_device", p.as_deref());
                self.output_device = p;
                self.set_tone(false, self.tone_hz);
                self.tone = None;
                self.tone_pending = None;
            }
            // Leave room for the slider's number and label.
            let slider_w = (ui.available_width() - 180.0).clamp(80.0, 160.0);
            ui.spacing_mut().slider_width = slider_w;
            if ui
                .add(egui::Slider::new(&mut self.tone_volume, 0.0..=0.6).text("tone volume"))
                .drag_stopped()
            {
                let v = format!("{:.2}", self.tone_volume);
                self.save_setting("tone_volume", Some(&v));
            }
            if let Some(m) = &self.tone_message {
                ui.colored_label(theme::CORAL, format!("Reference tone unavailable: {m}"));
            } else {
                ui.label(dim(
                    "Tip: use headphones so the reference tone doesn't leak into the microphone.",
                ));
            }
        });
        ui.add_space(8.0);
    }

    fn about_card(&mut self, ui: &mut egui::Ui) {
        theme::card(ui, None, |ui| {
            ui.set_width(ui.available_width());
            ui.label(section("About"));
            ui.label(format!("Vocal Forge {}", env!("CARGO_PKG_VERSION")));
            ui.label(dim(format!("Data: {}", self.db_location)));
            if let Some(e) = &self.db_error {
                ui.colored_label(theme::CORAL, e);
            }
            ui.label(dim("Pitch is detected with YIN. The resonance meter is a rough heuristic, not a measurement."));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::ExerciseResult;
    use serde_json::json;

    fn row(kind: &str, metrics: serde_json::Value) -> ExerciseResult {
        ExerciseResult {
            id: 1,
            session_id: 1,
            kind: kind.into(),
            lowest_hz: None,
            highest_hz: None,
            resonance_score: None,
            completed: true,
            metrics,
            created_at: "2026-12-09T22:01:00.123Z".into(),
        }
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(fmt_ts("2026-12-09T22:01:00.123Z"), "2026-12-09 22:01");
        assert_eq!(fmt_ts("short"), "short");
        assert_eq!(fmt_note(None), "—");
        assert_eq!(fmt_note(Some(440.0)), "A4");
        assert_eq!(kind_title("lip_trill"), "Lip trill");
        assert_eq!(kind_title("mystery"), "mystery");
        assert_eq!(range_text(130.81, 261.63), "C3–C4 · 1 octave");
        assert_eq!(
            range_text(130.81, 493.88),
            "C3–B4 · 1 octave + 11 semitones"
        );
        assert_eq!(range_text(220.0, 233.08), "A3–A#3 · 1 semitones");
        assert_eq!(range_text(440.0, 440.0), "A4–A4 · 0 semitones");
    }

    #[test]
    fn history_rows_say_when_the_demo_voice_sang() {
        let title = |metrics| result_title(&row("humming", metrics));
        assert_eq!(title(json!({"demo_input": true})), "Hum (demo)");
        assert_eq!(title(json!({"demo_input": false})), "Hum");
        assert_eq!(title(json!({})), "Hum");
    }

    #[test]
    fn result_details_are_readable_and_tolerate_missing_data() {
        assert_eq!(
            result_detail(&row("humming", json!({"target_note": "G3"}))),
            "on G3"
        );
        assert_eq!(
            result_detail(&row(
                "pitch_range",
                json!({"lowest_note": "C3", "highest_note": "B4"})
            )),
            "C3 to B4"
        );
        assert_eq!(
            result_detail(&row(
                "pitch_match",
                json!({"result": {"hits": 4, "rounds": [1, 2, 3, 4, 5]}})
            )),
            "4/5 notes matched"
        );
        assert_eq!(
            result_detail(&row("breathing", json!({"result": {"longest_secs": 9.25}}))),
            "longest hiss 9.2 s"
        );
        for k in [
            "humming",
            "pitch_range",
            "pitch_match",
            "breathing",
            "lip_trill",
            "crescendo",
            "unknown",
        ] {
            assert_eq!(result_detail(&row(k, json!({}))), "", "{k}");
            let _ = result_detail(&row(k, serde_json::Value::Null));
        }
    }

    #[test]
    fn enter_in_the_name_box_creates_the_singer_and_goes_home() {
        let db = crate::db::Db::open_in_memory().unwrap();
        let mut app = VocalForgeApp::with_db(Some(db), "m".into(), None);
        let ctx = egui::Context::default();
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let frame = |app: &mut VocalForgeApp, events: Vec<egui::Event>, focus: bool| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                app.welcome(ui);
                if focus {
                    let name = egui::Id::unique("profile-name");
                    ui.ctx().memory_mut(|m| m.request_focus(name));
                }
            });
            output.textures_delta.clear();
        };
        app.form.name = "Sean".into();
        frame(&mut app, Vec::new(), true);
        frame(&mut app, Vec::new(), false);
        frame(&mut app, vec![enter], false);
        assert_eq!(app.user().map(|u| u.name.as_str()), Some("Sean"));
        assert_eq!(app.screen, Screen::Home);
    }
}
