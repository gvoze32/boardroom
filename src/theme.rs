//! Flat green look in a light and a dark theme (same palette as FL Daily Edit),
//! plus the few widgets the screens share. Icons are drawn with the painter so
//! they never depend on font coverage.

use eframe::egui::{
    self, Atom, Button, Color32, CornerRadius, FontFamily, FontId, Frame, IdSalt, Margin, Pos2, Rect, Response, RichText, Sense,
    Shape, Stroke, TextWrapMode, Theme, Ui, Vec2, vec2,
};

const ACCENT_LIGHT: Color32 = Color32::from_rgb(0x12, 0x7A, 0x5C);
const ACCENT_DARK: Color32 = Color32::from_rgb(0x2E, 0xB8, 0x7E);
const RADIUS: u8 = 8;
/// Table row and header heights, sized for the body text.
pub const ROW_HEIGHT: f32 = 26.0;
pub const HEADER_HEIGHT: f32 = 28.0;

/// Tone of a message or status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Info,
    Muted,
}

pub fn apply(ctx: &egui::Context) {
    install_fallback_fonts(ctx);
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            let dark = theme == Theme::Dark;
            let accent = accent_of(dark);
            let v = &mut style.visuals;
            v.panel_fill = if dark { rgb(24, 26, 29) } else { rgb(244, 245, 247) };
            v.window_fill = if dark { rgb(33, 36, 40) } else { Color32::WHITE };
            v.extreme_bg_color = if dark { rgb(18, 20, 22) } else { Color32::WHITE };
            v.faint_bg_color = if dark { rgb(30, 33, 37) } else { rgb(238, 240, 243) };
            // Selected tabs, table rows and +N yr chips: green text on a pale green tint
            // (light) or white on a dimmed accent (dark).
            v.selection.bg_fill = if dark { accent.gamma_multiply(0.45) } else { rgb(0xD4, 0xEC, 0xE2) };
            v.selection.stroke = Stroke::new(1.0, if dark { Color32::WHITE } else { accent });
            v.hyperlink_color = accent;
            // egui's default text is a mid grey in both themes. Labels and values
            // read better near-black on white and near-white on black.
            let text = if dark { rgb(226, 229, 233) } else { rgb(28, 32, 36) };
            v.widgets.noninteractive.fg_stroke.color = text;
            v.widgets.inactive.fg_stroke.color = text;
            let radius = CornerRadius::same(RADIUS - 2);
            for widget in [
                &mut v.widgets.noninteractive,
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.open,
            ] {
                widget.corner_radius = radius;
            }
            v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, border_of(dark));
            v.widgets.inactive.weak_bg_fill = if dark { rgb(44, 48, 54) } else { rgb(232, 235, 239) };
            v.widgets.inactive.bg_fill = v.widgets.inactive.weak_bg_fill;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, border_of(dark));
            v.widgets.hovered.weak_bg_fill = if dark { rgb(56, 61, 68) } else { rgb(220, 224, 229) };
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, accent.gamma_multiply(0.6));
            v.widgets.active.weak_bg_fill = if dark { rgb(66, 72, 80) } else { rgb(208, 213, 219) };
            v.window_corner_radius = CornerRadius::same(RADIUS + 2);
            v.menu_corner_radius = radius;

            style.spacing.item_spacing = vec2(10.0, 8.0);
            style.spacing.button_padding = vec2(12.0, 6.0);
            style.spacing.interact_size.y = 30.0;
            style.spacing.icon_width = 18.0;
            style.spacing.icon_width_inner = 11.0;
            style.spacing.scroll.bar_width = 8.0;
            for (text_style, size) in [
                (egui::TextStyle::Heading, 24.0),
                (egui::TextStyle::Body, 15.5),
                (egui::TextStyle::Button, 15.5),
                (egui::TextStyle::Monospace, 14.0),
                (egui::TextStyle::Small, 13.5),
            ] {
                let family = if text_style == egui::TextStyle::Monospace { FontFamily::Monospace } else { FontFamily::Proportional };
                style.text_styles.insert(text_style, FontId::new(size, family));
            }
        });
    }
}

/// Player and club names can be in any script. egui's bundled font covers
/// Latin, Greek and Cyrillic; on Windows add the system fonts for CJK, Korean
/// and extra symbols so such names render instead of boxes.
fn install_fallback_fonts(ctx: &egui::Context) {
    let Some(windir) = std::env::var_os("WINDIR") else {
        return;
    };
    let fonts_dir = std::path::Path::new(&windir).join("Fonts");
    let candidates = [
        ("segoeui.ttf", "system-segoe-ui"),
        ("seguisym.ttf", "system-segoe-symbols"),
        ("YuGothM.ttc", "system-yu-gothic"),
        ("msyh.ttc", "system-ms-yahei"),
        ("malgun.ttf", "system-malgun"),
    ];
    let mut definitions = egui::FontDefinitions::default();
    let mut added = false;
    for (file, name) in candidates {
        let Ok(bytes) = std::fs::read(fonts_dir.join(file)) else {
            continue;
        };
        definitions.font_data.insert(name.to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            definitions.families.entry(family).or_default().push(name.to_owned());
        }
        added = true;
    }
    if added {
        ctx.set_fonts(definitions);
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn accent_of(dark: bool) -> Color32 {
    if dark { ACCENT_DARK } else { ACCENT_LIGHT }
}

fn border_of(dark: bool) -> Color32 {
    if dark { rgb(54, 58, 64) } else { rgb(221, 225, 230) }
}

pub fn accent(ui: &Ui) -> Color32 {
    accent_of(ui.visuals().dark_mode)
}

pub fn tone_color(ui: &Ui, tone: Tone) -> Color32 {
    match (tone, ui.visuals().dark_mode) {
        (Tone::Ok, false) => rgb(0x1B, 0x8A, 0x4B),
        (Tone::Ok, true) => rgb(0x4C, 0xD1, 0x8A),
        (Tone::Warn, false) => rgb(0xB2, 0x6A, 0x00),
        (Tone::Warn, true) => rgb(0xF2, 0xB1, 0x3B),
        (Tone::Info, false) => rgb(0x1F, 0x5F, 0xBF),
        (Tone::Info, true) => rgb(0x6C, 0xA8, 0xFF),
        // Secondary text stays readable: dark grey on white, light grey on black.
        (Tone::Muted, false) => rgb(0x52, 0x59, 0x62),
        (Tone::Muted, true) => rgb(0xB0, 0xB6, 0xBE),
    }
}

pub fn muted(ui: &Ui) -> Color32 {
    tone_color(ui, Tone::Muted)
}

/// A white-ish surface with a hairline border.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let dark = ui.visuals().dark_mode;
    Frame::new()
        .fill(if dark { rgb(33, 36, 40) } else { Color32::WHITE })
        .stroke(Stroke::new(1.0, border_of(dark)))
        .corner_radius(CornerRadius::same(RADIUS + 2))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Tinted full-width message box with a leading icon.
pub fn callout(ui: &mut Ui, tone: Tone, add: impl FnOnce(&mut Ui)) {
    let color = tone_color(ui, tone);
    Frame::new()
        .fill(color.gamma_multiply(if ui.visuals().dark_mode { 0.16 } else { 0.10 }))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // A row doesn't wrap by itself, and a long message would be cut off.
                ui.style_mut().wrap_mode = Some(TextWrapMode::Wrap);
                icon(ui, tone, color, 18.0);
                add(ui);
            });
        });
}

/// Inline status: icon + text in the tone's color.
pub fn chip(ui: &mut Ui, tone: Tone, text: impl Into<String>) {
    let color = tone_color(ui, tone);
    ui.horizontal_wrapped(|ui| {
        icon(ui, tone, color, 16.0);
        ui.label(RichText::new(text).color(color));
    });
}

/// Section title with a short accent bar in front.
pub fn section_title(ui: &mut Ui, title: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(4.0, 20.0), Sense::hover());
        ui.painter().rect_filled(rect, CornerRadius::same(2), accent(ui));
        ui.label(RichText::new(title).strong().size(17.0));
    });
}

/// Title of a table column that sorts the table; an arrow shows the order
/// when it is this column's (`Some(true)` = highest first).
pub fn sort_title(ui: &mut Ui, title: &str, order: Option<bool>) {
    ui.spacing_mut().item_spacing.x = 4.0;
    ui.strong(title);
    if let Some(down) = order {
        let (rect, _) = ui.allocate_exact_size(vec2(8.0, 6.0), Sense::hover());
        let (base, tip) = if down { (rect.top(), rect.bottom()) } else { (rect.bottom(), rect.top()) };
        let points = vec![Pos2::new(rect.left(), base), Pos2::new(rect.right(), base), Pos2::new(rect.center().x, tip)];
        ui.painter().add(Shape::convex_polygon(points, accent(ui), Stroke::NONE));
    }
}

/// A `size`-square glyph drawn from shapes.
fn icon(ui: &mut Ui, tone: Tone, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui, rect, tone, color);
}

fn paint_icon(ui: &Ui, rect: Rect, tone: Tone, color: Color32) {
    let painter = ui.painter();
    let c = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;
    let stroke = Stroke::new((r * 0.2).max(1.4), Color32::WHITE);
    let at = |dx: f32, dy: f32| Pos2::new(c.x + dx * r, c.y + dy * r);
    match tone {
        Tone::Ok => {
            painter.circle_filled(c, r, color);
            painter.line_segment([at(-0.42, 0.02), at(-0.1, 0.36)], stroke);
            painter.line_segment([at(-0.1, 0.36), at(0.45, -0.3)], stroke);
        }
        Tone::Info => {
            painter.circle_filled(c, r, color);
            painter.circle_filled(at(0.0, -0.4), r * 0.12, Color32::WHITE);
            painter.line_segment([at(0.0, -0.1), at(0.0, 0.42)], stroke);
        }
        Tone::Warn => {
            painter.add(egui::Shape::convex_polygon(
                vec![at(0.0, -0.95), at(0.95, 0.75), at(-0.95, 0.75)],
                color,
                Stroke::new(r * 0.2, color),
            ));
            painter.line_segment([at(0.0, -0.3), at(0.0, 0.25)], stroke);
            painter.circle_filled(at(0.0, 0.5), r * 0.1, Color32::WHITE);
        }
        Tone::Muted => {
            painter.circle_stroke(c, r * 0.8, Stroke::new((r * 0.18).max(1.2), color));
        }
    }
}

/// Filled green button for the main action of a screen.
pub fn primary_button(ui: &Ui, text: &str) -> Button<'static> {
    Button::new(RichText::new(text.to_owned()).strong().color(Color32::WHITE))
        .fill(accent(ui))
        .min_size(vec2(130.0, 34.0))
        .corner_radius(CornerRadius::same(RADIUS))
}

/// Line drawings for the tabs and the Save button, in the button's text colour.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub enum Glyph {
    /// Two arrows, one each way.
    Transfer,
    /// A person.
    Squad,
    /// A banknote.
    Budget,
    /// A trophy.
    League,
    /// A floppy disk.
    Save,
    /// A sun: switch to the light theme.
    Sun,
    /// A crescent moon: switch to the dark theme.
    Moon,
    /// A circular arrow: check for updates.
    Update,
    /// A left arrow returning along a curved stem.
    Undo,
}

const GLYPH_SIZE: f32 = 18.0;

/// The same button with `glyph` drawn in front of its text.
fn with_glyph(ui: &mut Ui, glyph: Glyph, make: impl FnOnce(Atom<'static>) -> Button<'static>, color: impl FnOnce(&Ui, &Response) -> Color32) -> Response {
    let id = IdSalt::new(glyph);
    let shown = make(Atom::custom(id, Vec2::splat(GLYPH_SIZE))).atom_ui(ui);
    if let Some(rect) = shown.rect(id) {
        paint_glyph(ui, rect, glyph, color(ui, &shown.response));
    }
    shown.response
}

/// Tab button: a glyph and a title, highlighted when selected.
pub fn tab_button(ui: &mut Ui, selected: bool, glyph: Glyph, title: &str) -> Response {
    let text = RichText::new(title.to_owned()).strong().size(16.5);
    with_glyph(
        ui,
        glyph,
        |icon| Button::selectable(selected, (icon, text)).min_size(vec2(150.0, 34.0)),
        |ui, response| ui.style().interact_selectable(response, selected).text_color(),
    )
}

/// `primary_button` with a glyph in front; disabled with the surrounding UI.
pub fn primary_glyph_button(ui: &mut Ui, glyph: Glyph, text: &str) -> Response {
    let (fill, text) = (accent(ui), RichText::new(text.to_owned()).strong().color(Color32::WHITE));
    with_glyph(
        ui,
        glyph,
        |icon| Button::new((icon, text)).fill(fill).min_size(vec2(130.0, 34.0)).corner_radius(CornerRadius::same(RADIUS)),
        |_, _| Color32::WHITE,
    )
}

/// A small button showing only `glyph`, in the plain button's text colour.
pub fn glyph_icon_button(ui: &mut Ui, glyph: Glyph) -> Response {
    with_glyph(ui, glyph, |icon| Button::new(icon).min_size(vec2(32.0, 28.0)), |ui, response| ui.style().interact(response).text_color())
}

fn paint_glyph(ui: &Ui, rect: Rect, glyph: Glyph, color: Color32) {
    let painter = ui.painter();
    let (c, r) = (rect.center(), rect.width().min(rect.height()) / 2.0);
    let stroke = Stroke::new(1.8, color);
    let at = |dx: f32, dy: f32| Pos2::new(c.x + dx * r, c.y + dy * r);
    let line = |points: &[(f32, f32)]| Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke);
    let closed = |points: &[(f32, f32)]| Shape::closed_line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke);
    match glyph {
        Glyph::Transfer => {
            painter.add(line(&[(-0.85, -0.4), (0.85, -0.4)]));
            painter.add(line(&[(0.45, -0.8), (0.85, -0.4), (0.45, 0.0)]));
            painter.add(line(&[(0.85, 0.4), (-0.85, 0.4)]));
            painter.add(line(&[(-0.45, 0.0), (-0.85, 0.4), (-0.45, 0.8)]));
        }
        Glyph::Squad => {
            painter.circle_stroke(at(0.0, -0.45), r * 0.36, stroke);
            // Shoulders: the upper half of an ellipse.
            let shoulders = (0..=12)
                .map(|i| {
                    let t = std::f32::consts::PI * i as f32 / 12.0;
                    at(-0.8 * t.cos(), 0.9 - 0.75 * t.sin())
                })
                .collect();
            painter.add(Shape::line(shoulders, stroke));
        }
        Glyph::Budget => {
            painter.add(closed(&[(-0.9, -0.55), (0.9, -0.55), (0.9, 0.55), (-0.9, 0.55)]));
            painter.circle_stroke(c, r * 0.28, stroke);
        }
        Glyph::League => {
            painter.add(closed(&[(-0.6, -0.85), (0.6, -0.85), (0.5, -0.15), (0.0, 0.2), (-0.5, -0.15)]));
            painter.add(line(&[(-0.6, -0.65), (-0.9, -0.65), (-0.9, -0.4), (-0.55, -0.2)]));
            painter.add(line(&[(0.6, -0.65), (0.9, -0.65), (0.9, -0.4), (0.55, -0.2)]));
            painter.add(line(&[(0.0, 0.2), (0.0, 0.6)]));
            painter.add(line(&[(-0.45, 0.8), (0.45, 0.8)]));
        }
        Glyph::Save => {
            painter.add(closed(&[(-0.85, -0.85), (0.5, -0.85), (0.85, -0.5), (0.85, 0.85), (-0.85, 0.85)]));
            painter.add(closed(&[(-0.45, -0.85), (0.3, -0.85), (0.3, -0.35), (-0.45, -0.35)]));
            painter.add(closed(&[(-0.5, 0.15), (0.5, 0.15), (0.5, 0.85), (-0.5, 0.85)]));
        }
        Glyph::Sun => {
            painter.circle_stroke(c, r * 0.32, stroke);
            for k in 0..8 {
                let (s, co) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                painter.add(line(&[(0.58 * co, 0.58 * s), (0.9 * co, 0.9 * s)]));
            }
        }
        Glyph::Update => {
            // Clockwise refresh arrow, with a clear gap below the arrowhead.
            let arc = (0..=24)
                .map(|i| {
                    let t = 0.55 + (std::f32::consts::TAU - 1.1) * i as f32 / 24.0;
                    at(0.72 * t.cos(), 0.72 * t.sin())
                })
                .collect();
            painter.add(Shape::line(arc, stroke));
            painter.add(line(&[(0.12, -0.38), (0.62, -0.38), (0.62, -0.88)]));
        }
        Glyph::Undo => {
            painter.add(line(&[(-0.3, -0.8), (-0.8, -0.3), (-0.3, 0.2)]));
            painter.add(line(&[(-0.8, -0.3), (0.3, -0.3), (0.65, -0.1), (0.8, 0.2), (0.65, 0.55), (0.3, 0.7), (-0.2, 0.7)]));
        }
        Glyph::Moon => {
            // The part of a circle outside a second, offset one, outlined.
            let (outer, inner) = (((0.0, 0.0), 0.8), ((0.38, -0.3), 0.62));
            let outside = |(x, y): (f32, f32), ((cx, cy), cr): ((f32, f32), f32)| (x - cx).hypot(y - cy) > cr;
            let arc = |((cx, cy), cr): ((f32, f32), f32), keep: &dyn Fn((f32, f32)) -> bool| -> Vec<(f32, f32)> {
                let n = 72;
                let p: Vec<((f32, f32), bool)> = (0..n)
                    .map(|i| {
                        let (s, co) = (std::f32::consts::TAU * i as f32 / n as f32).sin_cos();
                        let q = (cx + cr * co, cy + cr * s);
                        (q, keep(q))
                    })
                    .collect();
                let start = (0..n).find(|&i| p[i].1 && !p[(i + n - 1) % n].1).unwrap_or(0);
                (0..n).map(|k| p[(start + k) % n]).take_while(|q| q.1).map(|q| q.0).collect()
            };
            let mut rim = arc(outer, &|q| outside(q, inner));
            let mut cut = arc(inner, &|q| !outside(q, outer));
            let gap = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1);
            if let (Some(&end), Some(&first), Some(&last)) = (rim.last(), cut.first(), cut.last())
                && gap(end, last) < gap(end, first)
            {
                cut.reverse();
            }
            rim.append(&mut cut);
            painter.add(closed(&rim));
        }
    }
}

/// Undo one pending change, without relying on a font symbol.
pub fn undo_change_button(ui: &mut Ui) -> Response {
    glyph_icon_button(ui, Glyph::Undo)
}

/// Plain button with the same size and corners as `primary_button`.
pub fn secondary_button(text: &str) -> Button<'static> {
    Button::new(text.to_owned()).min_size(vec2(130.0, 34.0)).corner_radius(CornerRadius::same(RADIUS))
}
