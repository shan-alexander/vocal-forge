//! The live pitch "scope": a scrolling, glowing pitch trail with a target band,
//! optional guide curve, an animated orb at the present moment, and a level meter.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
    Ui, Vec2,
};

use crate::analysis::Frame;
use crate::notes::{cents_between, hz_to_midi, midi_name};
use crate::theme::{self, Fx, alpha, cents_color};

/// How close the singer is to the target.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Lock {
    /// No target, or not near it.
    #[default]
    None,
    /// Approaching: progress 0..1 of the hold needed.
    Holding(f32),
    /// On the note and held.
    Hit,
}

/// Everything the scope needs to draw one frame.
pub struct Scope<'a> {
    /// Stable id (animation state is keyed on it).
    pub id: &'a str,
    /// Analysis frames, oldest first.
    pub frames: &'a [Frame],
    /// The current time on the frames' clock.
    pub now: f32,
    /// Seconds of history (and future, with `now_frac < 1`) shown.
    pub window: f32,
    /// Horizontal position of "now" as a fraction of the width.
    pub now_frac: f32,
    /// Target note (MIDI, may be fractional) drawn as a band.
    pub target: Option<f32>,
    /// Half-width of the target band, cents.
    pub tolerance_cents: f32,
    /// A guide curve: absolute time → MIDI note (or `None` for a gap).
    pub guide: Option<&'a dyn Fn(f32) -> Option<f32>>,
    /// Hit/hold feedback.
    pub lock: Lock,
    /// Fixed visible range (MIDI), or `None` to follow the singing.
    pub y_range: Option<(f32, f32)>,
    /// Widget height.
    pub height: f32,
    /// Show the live orb (off for static result views).
    pub orb: bool,
    /// `Some(t0)`: a fixed timeline starting at `t0` and spanning `window` seconds
    /// (a moving playhead) instead of a scrolling trail.
    pub timeline_start: Option<f32>,
    /// Draw sung notes in the octave nearest the target/guide (octave-forgiving exercises).
    pub fold_octaves: bool,
}

impl<'a> Scope<'a> {
    /// A scrolling scope over `frames` with sensible defaults (8 s window, "now" at 85 %,
    /// no target, 300 px tall); tweak the public fields before calling [`show`].
    pub fn new(id: &'a str, frames: &'a [Frame], now: f32) -> Self {
        Self {
            id,
            frames,
            now,
            window: 8.0,
            now_frac: 0.85,
            target: None,
            tolerance_cents: 35.0,
            guide: None,
            lock: Lock::None,
            y_range: None,
            height: 300.0,
            orb: true,
            timeline_start: None,
            fold_octaves: false,
        }
    }
}

/// Visible MIDI range that follows the singing (smoothly) and always contains the target.
fn follow_range(ui: &Ui, s: &Scope) -> (f32, f32) {
    let mut lo = f32::MAX;
    let mut hi = f32::MIN;
    for f in s
        .frames
        .iter()
        .rev()
        .take_while(|f| s.now - f.t <= s.window)
    {
        if let Some(hz) = f.hz {
            let m = hz_to_midi(hz);
            lo = lo.min(m);
            hi = hi.max(m);
        }
    }
    if let Some(t) = s.target {
        lo = lo.min(t - 2.0);
        hi = hi.max(t + 2.0);
    }
    if let Some(g) = s.guide {
        for i in 0..=24 {
            let t = s.now + (i as f32 / 24.0 - s.now_frac) * s.window;
            if let Some(m) = g(t) {
                lo = lo.min(m - 1.0);
                hi = hi.max(m + 1.0);
            }
        }
    }
    let key = Id::unique(("scope-range", s.id));
    let prev: Option<(f32, f32)> = ui.ctx().data(|d| d.get_temp(key));
    let (want_lo, want_hi) = if lo <= hi {
        let span = (hi - lo + 6.0).max(15.0);
        let c = (hi + lo) / 2.0;
        (c - span / 2.0, c + span / 2.0)
    } else {
        prev.unwrap_or((48.0, 66.0))
    };
    ui.ctx()
        .data_mut(|d| d.insert_temp(key, (want_lo, want_hi)));
    (
        ui.ctx()
            .animate_value_with_time(Id::unique(("scope-lo", s.id)), want_lo, 0.45),
        ui.ctx()
            .animate_value_with_time(Id::unique(("scope-hi", s.id)), want_hi, 0.45),
    )
}

/// Draw the scope. Returns the widget rectangle (handy for placing effects).
pub fn show(ui: &mut Ui, s: &Scope, fx: &mut Fx) -> Rect {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), s.height), Sense::hover());
    let (lo, hi) = s.y_range.unwrap_or_else(|| follow_range(ui, s));
    let p = ui.painter_at(rect);
    let time = ui.input(|i| i.time) as f32;
    let radius = CornerRadius::same(14);
    p.rect_filled(rect, radius, Color32::from_rgb(0x09, 0x0B, 0x1A));

    let gutter = 46.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + gutter, rect.top() + 6.0),
        Pos2::new(rect.right() - 8.0, rect.bottom() - 6.0),
    );
    let span = (hi - lo).max(1.0);
    let y_of = |m: f32| plot.bottom() - (m - lo) / span * plot.height();
    let x_of = |t: f32| match s.timeline_start {
        Some(t0) => plot.left() + plot.width() * (t - t0) / s.window,
        None => plot.left() + plot.width() * (s.now_frac - (s.now - t) / s.window),
    };
    // Shift a sung note by whole octaves toward the target or guide, if asked to.
    let fold = |m: f32, t: f32| -> f32 {
        if !s.fold_octaves {
            return m;
        }
        let reference = s.guide.and_then(|g| g(t)).or(s.target);
        reference.map_or(m, |r| m + ((r - m) / 12.0).round() * 12.0)
    };

    // Note rows.
    let row_h = plot.height() / span;
    for m in (lo.floor() as i32 - 1)..=(hi.ceil() as i32 + 1) {
        let y = y_of(m as f32);
        if y < plot.top() - 1.0 || y > plot.bottom() + 1.0 {
            continue;
        }
        if theme::is_black(m) && row_h > 6.0 {
            let band = Rect::from_min_max(
                Pos2::new(plot.left(), (y - row_h / 2.0).max(plot.top())),
                Pos2::new(plot.right(), (y + row_h / 2.0).min(plot.bottom())),
            );
            p.rect_filled(band, 0.0, alpha(Color32::WHITE, 4));
        }
        let is_c = m.rem_euclid(12) == 0;
        let natural = !theme::is_black(m);
        if is_c || (natural && row_h > 11.0) {
            p.hline(
                plot.x_range(),
                y,
                Stroke::new(1.0, alpha(theme::STROKE, if is_c { 200 } else { 90 })),
            );
            p.text(
                Pos2::new(rect.left() + 10.0, y),
                Align2::LEFT_CENTER,
                midi_name(m),
                FontId::proportional(if is_c { 13.0 } else { 11.5 }),
                if is_c { theme::TEXT } else { theme::TEXT_DIM },
            );
        }
    }

    // Target band.
    let mut band_color = theme::GREEN;
    if let Some(t) = s.target {
        let tol = s.tolerance_cents / 100.0;
        let (y0, y1) = (y_of(t + tol), y_of(t - tol));
        let glow = match s.lock {
            Lock::Hit => 1.0,
            Lock::Holding(p) => 0.35 + 0.4 * p,
            Lock::None => 0.0,
        };
        band_color = if matches!(s.lock, Lock::Hit) {
            theme::GOLD
        } else {
            theme::GREEN
        };
        let band = Rect::from_min_max(Pos2::new(plot.left(), y0), Pos2::new(plot.right(), y1));
        p.rect_filled(band, 0.0, alpha(band_color, (30.0 + 70.0 * glow) as u8));
        p.hline(
            plot.x_range(),
            y_of(t),
            Stroke::new(1.5 + glow, alpha(band_color, (140.0 + 90.0 * glow) as u8)),
        );
        p.text(
            Pos2::new(plot.right() - 6.0, y0 - 9.0),
            Align2::RIGHT_CENTER,
            midi_name(t.round() as i32),
            FontId::proportional(12.5),
            alpha(band_color, 230),
        );
    }

    // Guide curve (soft wide stroke + crisp line; dimmer in the past).
    if let Some(g) = s.guide {
        let n = 180;
        let mut run: Vec<Pos2> = Vec::new();
        let flush = |run: &mut Vec<Pos2>, p: &egui::Painter| {
            if run.len() >= 2 {
                p.add(Shape::line(
                    run.clone(),
                    Stroke::new(14.0, alpha(theme::ACCENT, 34)),
                ));
                p.add(Shape::line(
                    run.clone(),
                    Stroke::new(3.0, alpha(theme::ACCENT, 210)),
                ));
            }
            run.clear();
        };
        for i in 0..=n {
            let t = s.now + (i as f32 / n as f32 - s.now_frac) * s.window;
            match g(t) {
                Some(m) => run.push(Pos2::new(x_of(t), y_of(m))),
                None => flush(&mut run, &p),
            }
        }
        flush(&mut run, &p);
    }

    // Pitch trail.
    let mut prev: Option<(Pos2, f32, f32, f32)> = None; // pos, time, midi, cents error
    let mut last_voiced: Option<(f32, f32)> = None;
    for f in s.frames {
        let age = s.now - f.t;
        let too_old = match s.timeline_start {
            Some(t0) => f.t < t0,
            None => age > s.window * s.now_frac.max(0.2) + 0.5,
        };
        if too_old || f.t > s.now + 0.001 {
            continue;
        }
        let Some(hz) = f.hz else {
            prev = None;
            continue;
        };
        let m = fold(hz_to_midi(hz), f.t);
        let pos = Pos2::new(x_of(f.t), y_of(m));
        last_voiced = Some((f.t, m));
        if let Some((pp, pt, pm, _)) = prev
            && f.t - pt < 0.09
            && (m - pm).abs() < 4.0
        {
            let fade = if s.timeline_start.is_some() {
                1.0
            } else {
                (1.0 - (age / (s.window * s.now_frac.max(0.2))).clamp(0.0, 1.0)).powf(0.7)
            };
            let color = match s.target {
                Some(t) => {
                    let cents = (m - t) * 100.0;
                    if cents.abs() <= s.tolerance_cents {
                        theme::GREEN
                    } else {
                        theme::mix(
                            theme::TEAL,
                            theme::CORAL,
                            ((cents.abs() - s.tolerance_cents) / 300.0).min(1.0) * 0.8,
                        )
                    }
                }
                None => theme::TEAL,
            };
            p.line_segment(
                [pp, pos],
                Stroke::new(9.0, alpha(color, (fade * 38.0) as u8)),
            );
            p.line_segment(
                [pp, pos],
                Stroke::new(3.2, alpha(color, (fade * 255.0) as u8)),
            );
        }
        prev = Some((pos, f.t, m, 0.0));
    }

    // Orb.
    if s.orb {
        let recent = last_voiced.filter(|(t, _)| s.now - t < 0.25);
        let visible =
            ui.ctx()
                .animate_bool_with_time(Id::unique(("orb-vis", s.id)), recent.is_some(), 0.18);
        if let Some((_, m)) = last_voiced {
            let shown = ui
                .ctx()
                .animate_value_with_time(Id::unique(("orb-y", s.id)), m, 0.07);
            let pos = Pos2::new(
                x_of(s.now),
                y_of(shown).clamp(plot.top() + 4.0, plot.bottom() - 4.0),
            );
            let (ring_color, locked) = match (s.target, s.lock) {
                (_, Lock::Hit) => (theme::GOLD, true),
                (Some(t), _) => (cents_color((m - t) * 100.0), false),
                (None, _) => (theme::TEAL, false),
            };
            let a = |v: f32| (visible * v) as u8;
            let pulse = 1.0 + 0.12 * (time * 7.0).sin();
            p.circle_filled(pos, 30.0 * pulse, alpha(ring_color, a(22.0)));
            p.circle_filled(pos, 20.0 * pulse, alpha(ring_color, a(46.0)));
            p.circle_filled(pos, 12.0, alpha(ring_color, a(255.0)));
            p.circle_filled(pos, 6.5, alpha(Color32::WHITE, a(255.0)));
            if locked {
                p.circle_stroke(
                    pos,
                    26.0 + 5.0 * (time * 9.0).sin(),
                    Stroke::new(2.5, alpha(theme::GOLD, a(220.0))),
                );
            }
            if let Some(c) = fx.ripple_requested.take() {
                fx.ripple(pos, c);
            }
        }
        p.vline(
            x_of(s.now),
            plot.y_range(),
            Stroke::new(1.0, alpha(theme::TEXT_DIM, 40)),
        );
    }
    p.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::STROKE),
        StrokeKind::Inside,
    );
    let _ = band_color;
    rect
}

/// Horizontal loudness bar from −80 to 0 dBFS with an optional gate marker.
pub fn level_meter(ui: &mut Ui, db: f32, gate_db: Option<f32>, width: f32) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 14.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(
        rect,
        CornerRadius::same(7),
        Color32::from_rgb(0x09, 0x0B, 0x1A),
    );
    let frac = ((db.max(-80.0) + 80.0) / 80.0).clamp(0.0, 1.0);
    let shown = ui
        .ctx()
        .animate_value_with_time(resp.id.with("level"), frac, 0.06);
    let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * shown, rect.height()));
    let color = if shown > 0.92 {
        theme::RED
    } else if shown > 0.75 {
        theme::GOLD
    } else {
        theme::TEAL
    };
    p.rect_filled(fill, CornerRadius::same(7), color);
    if let Some(g) = gate_db {
        let x = rect.left() + rect.width() * ((g.max(-80.0) + 80.0) / 80.0).clamp(0.0, 1.0);
        p.vline(x, rect.y_range(), Stroke::new(2.0, theme::CORAL));
    }
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0, theme::STROKE),
        StrokeKind::Inside,
    );
    if gate_db.is_some() {
        resp.on_hover_text(
            "The red tick is your voicing gate: quieter sound isn't treated as your voice.",
        );
    }
}

/// A static loudness curve (−70..0 dBFS) of `frames`, for result cards.
pub fn loudness_curve(ui: &mut Ui, frames: &[Frame], size: Vec2, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(
        rect,
        CornerRadius::same(10),
        Color32::from_rgb(0x09, 0x0B, 0x1A),
    );
    let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
        return;
    };
    let span = (last.t - first.t).max(0.1);
    let pts: Vec<Pos2> = frames
        .iter()
        .filter(|f| f.db.is_finite() && f.db > -75.0)
        .map(|f| {
            Pos2::new(
                rect.left() + 6.0 + (rect.width() - 12.0) * (f.t - first.t) / span,
                rect.bottom()
                    - 6.0
                    - (rect.height() - 12.0) * ((f.db.clamp(-70.0, 0.0) + 70.0) / 70.0),
            )
        })
        .collect();
    if pts.len() >= 2 {
        p.add(Shape::line(pts, Stroke::new(2.4, color)));
    }
    p.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, theme::STROKE),
        StrokeKind::Inside,
    );
}

/// "A4  +12¢" style text for the current pitch against an optional target (MIDI).
pub fn cents_off(hz: f32, target_midi: i32) -> f32 {
    cents_between(crate::notes::midi_to_hz(target_midi as f32), hz)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cents_off_matches_notes() {
        assert!(cents_off(440.0, 69).abs() < 0.01);
        assert!((cents_off(440.0, 70) + 100.0).abs() < 0.01);
    }

    fn render(frames: &[Frame], lock: Lock) {
        let ctx = egui::Context::default();
        let mut fx = Fx::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let scope = Scope {
                id: "t",
                frames,
                now: frames.last().map_or(0.0, |f| f.t),
                window: 8.0,
                now_frac: 0.6,
                target: Some(60.0),
                tolerance_cents: 30.0,
                guide: Some(&|t| (t > 0.0).then(|| 60.0 + (t * 0.5).sin())),
                lock,
                y_range: None,
                height: 240.0,
                orb: true,
                timeline_start: None,
                fold_octaves: false,
            };
            show(ui, &scope, &mut fx);
            level_meter(ui, -30.0, Some(-50.0), 200.0);
            loudness_curve(ui, frames, Vec2::new(200.0, 60.0), theme::GOLD);
        });
        out.textures_delta.clear();
    }

    fn render_timeline(frames: &[Frame]) {
        let ctx = egui::Context::default();
        let mut fx = Fx::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let scope = Scope {
                id: "tl",
                frames,
                now: 1.5,
                window: 8.0,
                now_frac: 0.0,
                target: None,
                tolerance_cents: 30.0,
                guide: Some(&|t| (0.0..=8.0).contains(&t).then_some(60.0 + t)),
                lock: Lock::None,
                y_range: Some((55.0, 75.0)),
                height: 200.0,
                orb: true,
                timeline_start: Some(0.0),
                fold_octaves: true,
            };
            show(ui, &scope, &mut fx);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn scope_draws_without_panicking_on_odd_input() {
        render(&[], Lock::None);
        let frames: Vec<Frame> = (0..300)
            .map(|i| {
                let t = i as f32 * 0.01;
                match i % 7 {
                    0 => Frame::unvoiced(t, -60.0),
                    _ => Frame::voiced(t, 200.0 + 40.0 * (t * 3.0).sin(), -20.0),
                }
            })
            .collect();
        render(&frames, Lock::Holding(0.5));
        render(&frames, Lock::Hit);
        render_timeline(&frames);
        // A single frame, a NaN-free but extreme pitch, and an unvoiced-only trace.
        render(&[Frame::voiced(0.0, 20_000.0, 0.0)], Lock::None);
        render(
            &[
                Frame::unvoiced(0.0, -100.0),
                Frame::unvoiced(0.01, f32::NEG_INFINITY),
            ],
            Lock::None,
        );
    }
}
