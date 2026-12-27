//! Look and feel: palette, typography, and the small custom-painted widgets
//! (cards, score rings, sparklines, piano strips, icons, confetti) the screens share.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Margin, Painter, Pos2, Rect, Response,
    RichText, Sense, Shape, Stroke, StrokeKind, TextStyle, Ui, Vec2,
};

use crate::exercises::ExerciseKind;
use crate::notes::midi_name;

// ---- palette ("night studio") -------------------------------------------------------

/// Window background.
pub const BG: Color32 = Color32::from_rgb(0x0C, 0x0E, 0x1F);
/// Top and bottom bars, dialogs.
pub const PANEL: Color32 = Color32::from_rgb(0x12, 0x15, 0x2E);
/// Card surface.
pub const CARD: Color32 = Color32::from_rgb(0x1A, 0x1E, 0x3D);
/// Hovered or raised card.
pub const CARD_HI: Color32 = Color32::from_rgb(0x25, 0x2A, 0x55);
/// Borders and gridlines.
pub const STROKE: Color32 = Color32::from_rgb(0x2E, 0x34, 0x66);
/// Primary text.
pub const TEXT: Color32 = Color32::from_rgb(0xE9, 0xEB, 0xF9);
/// Secondary text.
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x9A, 0xA1, 0xCB);
/// Violet accent (primary buttons, selection).
pub const ACCENT: Color32 = Color32::from_rgb(0x8B, 0x7C, 0xFF);
/// Warm accent (errors, low scores).
pub const CORAL: Color32 = Color32::from_rgb(0xFF, 0x7A, 0x90);
/// Cool accent (live pitch).
pub const TEAL: Color32 = Color32::from_rgb(0x38, 0xD9, 0xC0);
/// Highlight (locked on, warnings).
pub const GOLD: Color32 = Color32::from_rgb(0xFF, 0xC8, 0x57);
/// Success and on-pitch.
pub const GREEN: Color32 = Color32::from_rgb(0x5E, 0xE6, 0xA0);
/// Clipping.
pub const RED: Color32 = Color32::from_rgb(0xFF, 0x6B, 0x6B);

/// Avatar colours, picked by profile id.
pub const AVATARS: [Color32; 6] = [
    Color32::from_rgb(0x8B, 0x7C, 0xFF),
    Color32::from_rgb(0xFF, 0x7A, 0x90),
    Color32::from_rgb(0x38, 0xD9, 0xC0),
    Color32::from_rgb(0xFF, 0xC8, 0x57),
    Color32::from_rgb(0x5E, 0xB8, 0xFF),
    Color32::from_rgb(0xB8, 0x8B, 0xFF),
];

/// A colour with the given opacity (0–255).
pub fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Linear blend of two colours (`t` = 0 gives `a`, 1 gives `b`).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Colour for a score: coral → gold → green.
pub fn score_color(score: f32) -> Color32 {
    if score >= 75.0 {
        GREEN
    } else if score >= 50.0 {
        GOLD
    } else {
        CORAL
    }
}

/// Colour for a pitch error in cents.
pub fn cents_color(cents: f32) -> Color32 {
    match cents.abs() {
        c if c <= 15.0 => GREEN,
        c if c <= 35.0 => GOLD,
        _ => CORAL,
    }
}

/// Install the theme: dark palette, rounded widgets, roomier spacing, larger type.
pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = Color32::from_rgb(0x08, 0x0A, 0x16);
    v.faint_bg_color = alpha(CARD, 120);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = TEAL;
    v.selection.bg_fill = alpha(ACCENT, 140);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    let r = CornerRadius::same(9);
    for (w, fill) in [
        (&mut v.widgets.noninteractive, PANEL),
        (&mut v.widgets.inactive, CARD),
        (&mut v.widgets.hovered, CARD_HI),
        (&mut v.widgets.active, mix(CARD_HI, ACCENT, 0.35)),
        (&mut v.widgets.open, CARD_HI),
    ] {
        w.corner_radius = r;
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, STROKE);
        w.fg_stroke = Stroke::new(1.2, TEXT);
    }
    // Slider rails and progress-bar backgrounds use `bg_fill`; keep them visible.
    v.widgets.inactive.bg_fill = STROKE;
    v.widgets.hovered.bg_fill = mix(STROKE, ACCENT, 0.4);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    ctx.set_visuals(v);

    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(10.0, 9.0);
        s.spacing.button_padding = Vec2::new(14.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.slider_width = 160.0;
        s.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(28.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(15.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(15.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(12.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(15.0, FontFamily::Monospace),
            ),
        ]
        .into();
    });
}

// ---- text helpers ----------------------------------------------------------------

/// Large display text.
pub fn display(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).size(size).strong().color(TEXT)
}

/// Secondary, dimmed text.
pub fn dim(text: impl Into<String>) -> RichText {
    RichText::new(text).color(TEXT_DIM)
}

/// Small caps-like section label.
pub fn section(text: &str) -> RichText {
    RichText::new(text.to_uppercase())
        .size(12.5)
        .strong()
        .color(TEXT_DIM)
}

// ---- phone and wide layouts ------------------------------------------------------

/// Below this width, in points, a screen uses its phone layout: one column.
///
/// Phones held upright are about 360 to 430 points wide.
pub const PHONE_MAX_WIDTH: f32 = 640.0;

/// Whether the space left in `ui` calls for the phone layout.
///
/// Ask before adding anything to a row, which uses the space up.
///
/// ```
/// use eframe::egui::{self, vec2, Rect, Pos2, RawInput};
/// use vocal_forge::theme::is_phone;
///
/// let narrow_at = |width: f32| {
///     let mut narrow = false;
///     let input = RawInput {
///         screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 800.0))),
///         ..Default::default()
///     };
///     let mut out = egui::Context::default().run_ui(input, |ui| narrow = is_phone(ui));
///     out.textures_delta.clear();
///     narrow
/// };
/// assert!(narrow_at(390.0));
/// assert!(!narrow_at(1180.0));
/// ```
pub fn is_phone(ui: &Ui) -> bool {
    ui.available_width() < PHONE_MAX_WIDTH
}

/// Two parts of a screen: side by side when there is room, otherwise the second
/// below the first.
///
/// `add` is called once for each part, with 0 and then 1.
///
/// ```
/// use eframe::egui::{self, vec2, Rect, Pos2, RawInput};
/// use vocal_forge::theme::two_up;
///
/// let lefts_at = |width: f32| {
///     let mut lefts = [0.0; 2];
///     let input = RawInput {
///         screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 800.0))),
///         ..Default::default()
///     };
///     let mut out = egui::Context::default().run_ui(input, |ui| {
///         two_up(ui, |ui, part| lefts[part] = ui.label("part").rect.left());
///     });
///     out.textures_delta.clear();
///     lefts
/// };
/// let [first, second] = lefts_at(390.0);
/// assert_eq!(first, second);
/// let [first, second] = lefts_at(1180.0);
/// assert!(second > first + 500.0);
/// ```
pub fn two_up(ui: &mut Ui, mut add: impl FnMut(&mut Ui, usize)) {
    if is_phone(ui) {
        add(ui, 0);
        add(ui, 1);
    } else {
        ui.columns(2, |cols| {
            for (part, ui) in cols.iter_mut().enumerate() {
                add(ui, part);
            }
        });
    }
}

// ---- containers ------------------------------------------------------------------

/// A rounded card. `accent` tints the border.
pub fn card<R>(ui: &mut Ui, accent: Option<Color32>, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, accent.map_or(STROKE, |a| alpha(a, 150))))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(16))
        .show(ui, add)
        .inner
}

/// A small rounded label ("ready", "coming soon", ...).
pub fn chip(ui: &mut Ui, text: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(12.5), color);
    let size = galley.size() + Vec2::new(14.0, 6.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(99), alpha(color, 32));
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(99),
        Stroke::new(1.0, alpha(color, 110)),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
}

/// Paint a chip with its top-left corner at `pos` (for custom-painted cards).
pub fn chip_at(p: &Painter, pos: Pos2, text: &str, color: Color32) {
    let galley = p.layout_no_wrap(text.to_owned(), FontId::proportional(12.0), color);
    let rect = Rect::from_min_size(pos, galley.size() + Vec2::new(14.0, 6.0));
    p.rect_filled(rect, CornerRadius::same(99), alpha(color, 32));
    p.rect_stroke(
        rect,
        CornerRadius::same(99),
        Stroke::new(1.0, alpha(color, 110)),
        StrokeKind::Inside,
    );
    p.galley(rect.min + Vec2::new(7.0, 3.0), galley, color);
}

/// A filled call-to-action button.
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .strong()
                .color(Color32::from_rgb(0x10, 0x10, 0x28)),
        )
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .min_size(Vec2::new(0.0, 36.0)),
    )
}

/// A less prominent button.
pub fn quiet_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Button::new(RichText::new(text).color(TEXT)).min_size(Vec2::new(0.0, 32.0)))
}

// ---- avatars -----------------------------------------------------------------------

/// Colour for a profile id.
pub fn avatar_color(id: i64) -> Color32 {
    AVATARS[id.rem_euclid(AVATARS.len() as i64) as usize]
}

/// A circular avatar with the profile's initial.
pub fn avatar(ui: &mut Ui, id: i64, name: &str, size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let c = avatar_color(id);
    let p = ui.painter();
    if resp.hovered() {
        p.circle_filled(rect.center(), size / 2.0 + 3.0, alpha(c, 60));
    }
    p.circle_filled(rect.center(), size / 2.0, c);
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or('?', |c| c.to_ascii_uppercase());
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
        FontId::proportional(size * 0.5),
        Color32::from_rgb(0x10, 0x10, 0x28),
    );
    resp
}

// ---- charts ------------------------------------------------------------------------

/// A circular score gauge that animates up to `score` (0–100).
pub fn score_ring(ui: &mut Ui, id: &str, score: f32, size: f32) {
    let shown = ui
        .ctx()
        .animate_value_with_time(egui::Id::unique(("ring", id)), score, 0.9);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let r = size / 2.0 - 7.0;
    p.circle_stroke(c, r, Stroke::new(8.0, alpha(STROKE, 200)));
    let frac = (shown / 100.0).clamp(0.0, 1.0);
    if frac > 0.002 {
        let color = score_color(shown);
        let steps = ((frac * 90.0) as usize).max(2);
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let a = -std::f32::consts::FRAC_PI_2
                    + frac * std::f32::consts::TAU * i as f32 / steps as f32;
                c + Vec2::new(a.cos(), a.sin()) * r
            })
            .collect();
        p.add(Shape::line(
            pts.clone(),
            Stroke::new(14.0, alpha(color, 40)),
        ));
        p.add(Shape::line(pts, Stroke::new(8.0, color)));
    }
    p.text(
        c,
        Align2::CENTER_CENTER,
        format!("{shown:.0}"),
        FontId::proportional(size * 0.34),
        TEXT,
    );
}

/// A tiny line chart of recent values (oldest first).
pub fn sparkline(ui: &mut Ui, values: &[f64], size: Vec2, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    if values.len() < 2 {
        p.hline(
            rect.x_range(),
            rect.center().y,
            Stroke::new(1.0, alpha(TEXT_DIM, 90)),
        );
        if let Some(v) = values.first() {
            p.circle_filled(rect.center(), 3.0, color);
            let _ = v;
        }
        return;
    }
    let (lo, hi) = (0.0f64, 100.0f64);
    let pts: Vec<Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            Pos2::new(
                rect.left() + rect.width() * i as f32 / (values.len() - 1) as f32,
                rect.bottom()
                    - 3.0
                    - ((v.clamp(lo, hi) - lo) / (hi - lo)) as f32 * (rect.height() - 6.0),
            )
        })
        .collect();
    let mut fill = pts.clone();
    fill.push(Pos2::new(rect.right(), rect.bottom()));
    fill.push(Pos2::new(rect.left(), rect.bottom()));
    p.add(Shape::convex_polygon(fill, alpha(color, 22), Stroke::NONE));
    p.add(Shape::line(pts.clone(), Stroke::new(2.0, color)));
    p.circle_filled(*pts.last().expect("len >= 2"), 3.5, color);
}

/// Seven-ish vertical bars (oldest left). `labels` has one short label per bar.
pub fn bar_chart(ui: &mut Ui, counts: &[u32], labels: &[&str], size: Vec2, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    let max = counts.iter().copied().max().unwrap_or(0).max(1) as f32;
    let n = counts.len().max(1) as f32;
    let slot = rect.width() / n;
    for (i, c) in counts.iter().enumerate() {
        let x = rect.left() + slot * (i as f32 + 0.5);
        let h = (rect.height() - 18.0) * (*c as f32 / max);
        let bar = Rect::from_min_max(
            Pos2::new(x - slot * 0.28, rect.bottom() - 18.0 - h.max(4.0)),
            Pos2::new(x + slot * 0.28, rect.bottom() - 18.0),
        );
        let last = i + 1 == counts.len();
        let col = if *c == 0 {
            alpha(STROKE, 220)
        } else if last {
            color
        } else {
            alpha(color, 170)
        };
        p.rect_filled(bar, CornerRadius::same(5), col);
        if *c > 0 {
            p.text(
                Pos2::new(x, bar.top() - 7.0),
                Align2::CENTER_CENTER,
                c.to_string(),
                FontId::proportional(11.0),
                TEXT_DIM,
            );
        }
        if let Some(l) = labels.get(i) {
            p.text(
                Pos2::new(x, rect.bottom() - 6.0),
                Align2::CENTER_CENTER,
                *l,
                FontId::proportional(11.5),
                if last { TEXT } else { TEXT_DIM },
            );
        }
    }
}

/// A piano keyboard strip from `lo_midi` to `hi_midi` with the singer's range highlighted
/// and (optionally) the current pitch marked.
pub fn piano_strip(
    ui: &mut Ui,
    (lo_midi, hi_midi): (i32, i32),
    range: Option<(f32, f32)>,
    now: Option<f32>,
    height: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let p = ui.painter();
    let n_white = (lo_midi..=hi_midi).filter(|m| !is_black(*m)).count().max(1) as f32;
    let kw = rect.width() / n_white;
    let in_range =
        |m: i32| range.is_some_and(|(a, b)| (m as f32) >= a.round() && (m as f32) <= b.round());
    let mut x = rect.left();
    let mut centers: Vec<(i32, f32)> = Vec::new();
    for m in lo_midi..=hi_midi {
        if is_black(m) {
            centers.push((m, x));
            continue;
        }
        let key = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(kw - 1.5, rect.height()));
        let fill = if in_range(m) {
            mix(Color32::WHITE, ACCENT, 0.55)
        } else {
            Color32::from_rgb(0xDD, 0xDF, 0xEE)
        };
        p.rect_filled(
            key,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 5,
                se: 5,
            },
            fill,
        );
        if m % 12 == 0 {
            p.text(
                Pos2::new(key.center().x, key.bottom() - 9.0),
                Align2::CENTER_CENTER,
                midi_name(m),
                FontId::proportional(10.5),
                Color32::from_rgb(0x30, 0x34, 0x60),
            );
        }
        centers.push((m, x + kw));
        x += kw;
    }
    for (m, edge) in centers.iter().filter(|(m, _)| is_black(*m)) {
        let w = kw * 0.62;
        let key = Rect::from_min_size(
            Pos2::new(edge - w / 2.0, rect.top()),
            Vec2::new(w, rect.height() * 0.6),
        );
        let fill = if in_range(*m) {
            mix(Color32::from_rgb(0x20, 0x22, 0x44), ACCENT, 0.8)
        } else {
            Color32::from_rgb(0x1B, 0x1D, 0x38)
        };
        p.rect_filled(
            key,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 3,
                se: 3,
            },
            fill,
        );
    }
    if let Some(m) = now {
        let frac = (m - lo_midi as f32 + 0.5) / (hi_midi - lo_midi + 1) as f32;
        let xx = rect.left() + rect.width() * frac.clamp(0.0, 1.0);
        p.vline(xx, rect.y_range(), Stroke::new(2.0, GOLD));
        p.circle_filled(Pos2::new(xx, rect.top() + 4.0), 4.5, GOLD);
    }
}

/// Whether a MIDI note is a black key.
pub fn is_black(midi: i32) -> bool {
    matches!(midi.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

// ---- icons -------------------------------------------------------------------------

/// A flame, for the streak counter.
pub fn paint_flame(p: &Painter, center: Pos2, size: f32, color: Color32) {
    let pts: Vec<Pos2> = (0..=40)
        .map(|i| {
            let t = i as f32 / 40.0 * std::f32::consts::TAU;
            // A teardrop that tapers to a point at the top.
            let y = -t.cos();
            let w = t.sin() * (0.62 - 0.38 * y.max(0.0)) * (1.0 - 0.15 * y.max(0.0));
            center
                + Vec2::new(
                    w * size * 0.5,
                    -y * size * 0.5 + if y > 0.0 { -size * 0.05 } else { 0.0 },
                )
        })
        .collect();
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    let inner: Vec<Pos2> = (0..=30)
        .map(|i| {
            let t = i as f32 / 30.0 * std::f32::consts::TAU;
            let y = -t.cos();
            let w = t.sin() * (0.34 - 0.2 * y.max(0.0));
            center + Vec2::new(w * size * 0.5, size * 0.18 - y * size * 0.22)
        })
        .collect();
    p.add(Shape::convex_polygon(
        inner,
        mix(color, Color32::WHITE, 0.6),
        Stroke::NONE,
    ));
}

/// A small painted icon for each exercise.
pub fn paint_icon(p: &Painter, rect: Rect, kind: ExerciseKind, color: Color32, time: f64) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    p.circle_filled(c, s / 2.0, alpha(color, 36));
    let stroke = Stroke::new(2.6, color);
    match kind {
        ExerciseKind::Breathing => {
            let k = 0.5 + 0.5 * (time as f32 * 1.6).sin();
            for (i, r) in [0.16f32, 0.27, 0.38].iter().enumerate() {
                let rr = s * (r + 0.03 * k * (i as f32 + 1.0) / 3.0);
                p.circle_stroke(c, rr, Stroke::new(2.4, alpha(color, 255 - i as u8 * 60)));
            }
        }
        ExerciseKind::Humming => {
            for i in -3..=3i32 {
                let h = s
                    * (0.12 + 0.2 * (1.0 - (i.abs() as f32) / 4.0))
                    * (0.7 + 0.3 * (time as f32 * 4.0 + i as f32).sin());
                let x = c.x + i as f32 * s * 0.1;
                p.line_segment(
                    [Pos2::new(x, c.y - h), Pos2::new(x, c.y + h)],
                    Stroke::new(3.2, color),
                );
            }
        }
        ExerciseKind::LipTrill => {
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let u = i as f32 / 24.0;
                    Pos2::new(
                        c.x - s * 0.34 + u * s * 0.68,
                        c.y - (u * std::f32::consts::TAU).sin() * s * 0.2,
                    )
                })
                .collect();
            p.add(Shape::line(pts, stroke));
        }
        ExerciseKind::Crescendo => {
            for i in 0..4 {
                let h = s * (0.12 + 0.1 * i as f32);
                let x = c.x - s * 0.24 + i as f32 * s * 0.16;
                p.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(x - s * 0.04, c.y + s * 0.26 - h),
                        Pos2::new(x + s * 0.04, c.y + s * 0.26),
                    ),
                    CornerRadius::same(3),
                    alpha(color, 120 + 45 * i as u8),
                );
            }
        }
        ExerciseKind::PitchRange => {
            for i in 0..5 {
                let x = c.x - s * 0.3 + i as f32 * s * 0.15;
                p.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(x, c.y - s * 0.24),
                        Vec2::new(s * 0.12, s * 0.48),
                    ),
                    CornerRadius::same(3),
                    alpha(color, 200),
                );
            }
            for i in [0, 1, 3] {
                let x = c.x - s * 0.3 + i as f32 * s * 0.15 + s * 0.09;
                p.rect_filled(
                    Rect::from_min_size(Pos2::new(x, c.y - s * 0.24), Vec2::new(s * 0.1, s * 0.28)),
                    CornerRadius::same(2),
                    Color32::from_rgb(0x14, 0x16, 0x30),
                );
            }
        }
        ExerciseKind::PitchMatch => {
            p.circle_stroke(c, s * 0.3, stroke);
            p.circle_stroke(c, s * 0.16, stroke);
            p.circle_filled(c, s * 0.05, color);
            p.line_segment(
                [
                    Pos2::new(c.x - s * 0.4, c.y),
                    Pos2::new(c.x - s * 0.22, c.y),
                ],
                stroke,
            );
            p.line_segment(
                [
                    Pos2::new(c.x + s * 0.22, c.y),
                    Pos2::new(c.x + s * 0.4, c.y),
                ],
                stroke,
            );
        }
    }
}

/// Accent colour for each exercise.
pub fn kind_color(kind: ExerciseKind) -> Color32 {
    match kind {
        ExerciseKind::Breathing => TEAL,
        ExerciseKind::Humming => ACCENT,
        ExerciseKind::LipTrill => CORAL,
        ExerciseKind::Crescendo => GOLD,
        ExerciseKind::PitchRange => Color32::from_rgb(0x5E, 0xB8, 0xFF),
        ExerciseKind::PitchMatch => GREEN,
    }
}

// ---- particles ---------------------------------------------------------------------

/// A confetti piece.
#[derive(Debug, Clone, Copy)]
struct Piece {
    pos: Pos2,
    vel: Vec2,
    spin: f32,
    angle: f32,
    life: f32,
    color: Color32,
    size: f32,
}

/// Confetti and ripples that celebrate a success.
#[derive(Debug, Default)]
pub struct Fx {
    pieces: Vec<Piece>,
    ripples: Vec<(Pos2, f32, Color32)>,
    seed: u32,
    /// Set to request a confetti burst on the next drawn frame.
    pub confetti_requested: bool,
    /// Set to request a ripple at the pitch orb on the next drawn frame.
    pub ripple_requested: Option<Color32>,
}

impl Fx {
    fn rnd(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.seed >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Burst confetti from the top centre of `area`.
    pub fn burst(&mut self, area: Rect) {
        let colors = [ACCENT, CORAL, TEAL, GOLD, GREEN];
        for i in 0..90 {
            let (a, b, c, d) = (self.rnd(), self.rnd(), self.rnd(), self.rnd());
            let angle = -std::f32::consts::FRAC_PI_2 + (a - 0.5) * 2.2;
            let speed = 240.0 + 420.0 * b;
            self.pieces.push(Piece {
                pos: Pos2::new(
                    area.center().x + (c - 0.5) * area.width() * 0.3,
                    area.top() + 30.0,
                ),
                vel: Vec2::new(angle.cos(), angle.sin()) * speed,
                spin: (d - 0.5) * 12.0,
                angle: d * 6.0,
                life: 1.8 + c,
                color: colors[i % colors.len()],
                size: 5.0 + 5.0 * d,
            });
        }
    }

    /// Add a ripple at `pos`.
    pub fn ripple(&mut self, pos: Pos2, color: Color32) {
        self.ripples.push((pos, 0.0, color));
    }

    /// Whether anything is animating (the caller keeps repainting).
    pub fn active(&self) -> bool {
        !self.pieces.is_empty() || !self.ripples.is_empty() || self.confetti_requested
    }

    /// Advance by `dt` seconds and paint on the foreground layer.
    pub fn draw(&mut self, ctx: &egui::Context, area: Rect, dt: f32) {
        if self.confetti_requested {
            self.confetti_requested = false;
            self.burst(area);
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("fx"),
        ));
        for p in &mut self.pieces {
            p.vel.y += 900.0 * dt;
            p.vel *= 1.0 - 0.9 * dt;
            p.pos += p.vel * dt;
            p.angle += p.spin * dt;
            p.life -= dt;
            let a = (p.life.clamp(0.0, 0.6) / 0.6 * 255.0) as u8;
            let (s, c) = p.angle.sin_cos();
            let (dx, dy) = (Vec2::new(c, s) * p.size, Vec2::new(-s, c) * p.size * 0.5);
            painter.add(Shape::convex_polygon(
                vec![
                    p.pos - dx - dy,
                    p.pos + dx - dy,
                    p.pos + dx + dy,
                    p.pos - dx + dy,
                ],
                alpha(p.color, a),
                Stroke::NONE,
            ));
        }
        self.pieces
            .retain(|p| p.life > 0.0 && p.pos.y < area.bottom() + 60.0);
        for (pos, age, color) in &mut self.ripples {
            *age += dt;
            let t = (*age / 0.7).clamp(0.0, 1.0);
            painter.circle_stroke(
                *pos,
                8.0 + 60.0 * t,
                Stroke::new(
                    3.0 * (1.0 - t) + 0.5,
                    alpha(*color, ((1.0 - t) * 220.0) as u8),
                ),
            );
        }
        self.ripples.retain(|(_, age, _)| *age < 0.7);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_helpers() {
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 0.0), Color32::BLACK);
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 1.0), Color32::WHITE);
        assert_eq!(
            mix(Color32::BLACK, Color32::WHITE, 7.0),
            Color32::WHITE,
            "clamped"
        );
        assert_eq!(alpha(RED, 0).a(), 0);
        assert_eq!(score_color(90.0), GREEN);
        assert_eq!(score_color(60.0), GOLD);
        assert_eq!(score_color(10.0), CORAL);
        assert_eq!(cents_color(-10.0), GREEN);
        assert_eq!(cents_color(30.0), GOLD);
        assert_eq!(cents_color(80.0), CORAL);
    }

    #[test]
    fn black_keys_and_avatars() {
        let blacks: Vec<i32> = (60..72).filter(|m| is_black(*m)).collect();
        assert_eq!(blacks, [61, 63, 66, 68, 70]);
        assert!(!is_black(60) && !is_black(-12));
        assert!(is_black(-11));
        assert_eq!(avatar_color(0), avatar_color(AVATARS.len() as i64));
        assert_ne!(avatar_color(0), avatar_color(1));
        let _ = avatar_color(-5);
    }

    #[test]
    fn confetti_lives_and_dies() {
        let mut fx = Fx::default();
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        fx.burst(area);
        assert!(fx.active());
        let ctx = egui::Context::default();
        for _ in 0..400 {
            fx.draw(&ctx, area, 0.016);
        }
        assert!(!fx.active(), "all pieces expire");
    }
}
