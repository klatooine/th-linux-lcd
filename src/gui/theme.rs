//! Colours, fonts and the small widgets every screen uses.

use eframe::egui;
use egui::{
    Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Pos2, Rect, Response,
    RichText, Role, Sense, Stroke, StrokeKind, TextureId, Ui, Vec2, WidgetInfo,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(21, 23, 26);
pub const PANEL: Color32 = Color32::from_rgb(28, 31, 35);
pub const RAISED: Color32 = Color32::from_rgb(38, 42, 47);
pub const ACTIVE: Color32 = Color32::from_rgb(58, 64, 72);
pub const LINE: Color32 = Color32::from_rgb(51, 56, 62);
pub const EDGE: Color32 = Color32::from_rgb(69, 76, 84);
pub const TEXT: Color32 = Color32::from_rgb(238, 240, 242);
pub const MUTED: Color32 = Color32::from_rgb(180, 187, 194);
pub const DARK: Color32 = Color32::from_rgb(14, 16, 18);
/// Live on the LCD, or saved in the cooler.
pub const GREEN: Color32 = Color32::from_rgb(107, 214, 154);
/// Writing to the cooler.
pub const AMBER: Color32 = Color32::from_rgb(242, 182, 76);
pub const AMBER_DIM: Color32 = Color32::from_rgb(74, 58, 25);
pub const RED: Color32 = Color32::from_rgb(240, 138, 122);

pub const RADIUS: u8 = 8;

pub fn setup(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let faces: [(&str, &'static [u8]); 3] = [
        ("regular", include_bytes!("../../assets/fonts/instrumentsans/InstrumentSans-Regular.ttf")),
        ("medium", include_bytes!("../../assets/fonts/instrumentsans/InstrumentSans-Medium.ttf")),
        ("semibold", include_bytes!("../../assets/fonts/instrumentsans/InstrumentSans-SemiBold.ttf")),
    ];
    for (name, bytes) in faces {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
        let family = if name == "regular" { FontFamily::Proportional } else { FontFamily::Name(name.into()) };
        let chain = std::iter::once(name.to_string()).chain(fallback.iter().cloned()).collect();
        fonts.families.insert(family, chain);
    }
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = Color32::from_rgb(62, 128, 92);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.slider_trailing_fill = true;
        let w = &mut v.widgets;
        for (w, fill, edge) in [
            (&mut w.noninteractive, PANEL, LINE),
            (&mut w.inactive, RAISED, EDGE),
            (&mut w.hovered, ACTIVE, MUTED),
            (&mut w.active, ACTIVE, TEXT),
            (&mut w.open, ACTIVE, TEXT),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, edge);
            w.fg_stroke = Stroke::new(1.0, TEXT);
            w.corner_radius = CornerRadius::same(RADIUS);
            w.expansion = 0.0;
        }
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(16.0, 8.0);
        style.spacing.interact_size.y = 24.0;
    });
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn heading(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(semibold(size)).color(TEXT)
}

pub fn body(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text).size(14.0).color(color)
}

// ── Buttons ───────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The one thing to do next.
    Primary,
    /// Writes to the cooler's memory.
    Write,
    Normal,
}

pub fn button(ui: &mut Ui, kind: Kind, enabled: bool, label: &str) -> bool {
    let (fill, edge, text) = match kind {
        Kind::Primary => (TEXT, TEXT, BG),
        Kind::Write => (AMBER, AMBER, Color32::from_rgb(29, 21, 3)),
        Kind::Normal => (RAISED, EDGE, TEXT),
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).font(semibold(14.0)).color(text))
            .fill(fill)
            .stroke(Stroke::new(1.0, edge))
            .min_size(Vec2::new(0.0, 38.0)),
    )
    .clicked()
}

pub fn link(ui: &mut Ui, label: &str) -> bool {
    ui.add(egui::Button::new(RichText::new(label).size(13.0).color(MUTED).underline()).frame(false)).clicked()
}

/// One choice of a small set, such as a tab.
pub fn choice(ui: &mut Ui, label: &str, active: bool) -> bool {
    let (fill, edge, text) = if active { (RAISED, TEXT, TEXT) } else { (Color32::TRANSPARENT, EDGE, MUTED) };
    let b = egui::Button::new(RichText::new(label).font(semibold(14.0)).color(text))
        .fill(fill)
        .stroke(Stroke::new(1.0, edge))
        .min_size(Vec2::new(0.0, 38.0));
    let resp = ui.add(b);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, active, label));
    resp.clicked()
}

/// A clickable box painted by the caller. Returns the response and its fill.
pub fn tile(ui: &mut Ui, size: Vec2, enabled: bool, active: bool, label: &str) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, enabled, active, label));
    let fill = if active || (enabled && resp.hovered()) { RAISED } else { Color32::TRANSPARENT };
    let edge = if resp.has_focus() {
        Stroke::new(2.0, TEXT)
    } else if active {
        Stroke::new(1.0, TEXT)
    } else {
        Stroke::NONE
    };
    ui.painter().rect(rect, RADIUS, fill, edge, StrokeKind::Inside);
    resp
}

// ── Checkbox and radio ────────────────────────────────────────────────────────

/// A full-width row: mark, label, and an optional value at the right edge.
fn mark_row(ui: &mut Ui, enabled: bool, on: bool, round: bool, label: &str, value: Option<&str>) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), sense);
    let kind = if round { Role::RadioButton } else { Role::CheckBox };
    resp.widget_info(|| WidgetInfo::selected(kind, enabled, on, label));
    let p = ui.painter();
    let c = Pos2::new(rect.left() + 10.0, rect.center().y);
    let (ink, dim) = if enabled { (TEXT, MUTED) } else { (EDGE, EDGE) };
    let fill = match (on, enabled) {
        (true, true) => GREEN,
        (true, false) => EDGE,
        (false, _) => RAISED,
    };
    let edge = if resp.hovered() || resp.has_focus() {
        TEXT
    } else if on {
        fill
    } else {
        dim
    };
    let stroke = Stroke::new(if resp.has_focus() { 2.0 } else { 1.0 }, edge);
    if round {
        p.circle(
            c,
            8.5,
            if on { RAISED } else { fill },
            Stroke::new(stroke.width.max(1.5), if on { fill } else { edge }),
        );
        if on {
            p.circle_filled(c, 4.5, fill);
        }
    } else {
        p.rect(Rect::from_center_size(c, Vec2::splat(18.0)), 4, fill, stroke, StrokeKind::Inside);
        if on {
            let tick = [c + Vec2::new(-4.5, 0.5), c + Vec2::new(-1.2, 3.8), c + Vec2::new(4.8, -3.6)];
            p.line(tick.to_vec(), Stroke::new(2.2, BG));
        }
    }
    p.text(Pos2::new(rect.left() + 30.0, c.y), Align2::LEFT_CENTER, label, FontId::proportional(14.0), ink);
    if let Some(v) = value {
        p.text(rect.right_center(), Align2::RIGHT_CENTER, v, FontId::proportional(14.0), dim);
    }
    resp
}

pub fn checkbox(ui: &mut Ui, enabled: bool, on: bool, label: &str, value: Option<&str>) -> bool {
    mark_row(ui, enabled, on, false, label, value).clicked()
}

pub fn radio(ui: &mut Ui, enabled: bool, on: bool, label: &str) -> bool {
    mark_row(ui, enabled, on, true, label, None).clicked()
}

// ── Pictures ──────────────────────────────────────────────────────────────────

/// Draw a square texture as a disc, turned clockwise by `rotation` degrees.
pub fn disc(p: &egui::Painter, center: Pos2, radius: f32, tex: TextureId, rotation: i32, tint: Color32) {
    const N: u32 = 96;
    let mut mesh = egui::Mesh::with_texture(tex);
    let turn = (rotation as f32).to_radians();
    for i in 0..=N {
        let (pos, uv) = if i == 0 {
            (center, Pos2::new(0.5, 0.5))
        } else {
            let a = i as f32 / N as f32 * std::f32::consts::TAU;
            let (s, c) = a.sin_cos();
            let (us, uc) = (a - turn).sin_cos();
            (center + Vec2::new(c, s) * radius, Pos2::new(0.5 + uc * 0.5, 0.5 + us * 0.5))
        };
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: tint });
        if i > 0 {
            mesh.indices.extend([0, i, if i == N { 1 } else { i + 1 }]);
        }
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Centred text that is cut with an ellipsis after `rows` lines. Returns its height.
pub fn caption(p: &egui::Painter, top: Pos2, width: f32, rows: usize, text: &str, font: FontId, color: Color32) -> f32 {
    let mut job = egui::text::LayoutJob::simple(text.into(), font, color, width);
    job.halign = egui::Align::Center;
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = false;
    let galley = p.layout_job(job);
    let h = galley.size().y;
    p.galley(top, galley, color);
    h
}

pub fn note_frame() -> egui::Frame {
    egui::Frame::new().fill(RAISED).corner_radius(RADIUS).inner_margin(Margin::same(16))
}
