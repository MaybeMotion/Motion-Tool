//! Drawing pieces shared by every page: cards, buttons, checkboxes, pills
//! (risk levels, warnings), skeleton loaders, banners and line icons.
//!
//! Everything is painted with egui's painter so MotionTool looks like the rest
//! of the Motion suite, and every animation goes through `reduced` so the
//! "reduce motion" setting turns them all off in one place.

pub mod dialog;
pub mod sidebar;
pub mod toast;

use eframe::egui::{
    self, epaint::PathShape, pos2, vec2, Align2, Color32, CornerRadius, Id, Mesh, Painter, Pos2, Rect, Response, Sense, Shadow, Shape,
    Stroke, StrokeKind, Ui,
};
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::meta::{Evidence, Risk};

pub fn corner(r: f32) -> CornerRadius {
    CornerRadius::same(r.clamp(0.0, 255.0) as u8)
}

pub fn glow(p: &Painter, rect: Rect, radius: f32, color: Color32, blur: f32) {
    let shadow = Shadow { offset: [0, 0], blur: blur.clamp(0.0, 255.0) as u8, spread: 0, color };
    p.add(shadow.as_shape(rect, corner(radius)));
}

pub fn card_fill(pal: &Palette) -> Color32 {
    mix(pal.background, pal.surface, 0.45)
}

/// A rounded card filling the available width; returns what `add` returns.
pub fn card<R>(ui: &mut Ui, pal: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(card_fill(pal))
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(corner(14.0))
        .inner_margin(egui::Margin::symmetric(20, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Soft blobs of accent colour behind the page (the suite's ambient light).
pub fn ambient(p: &Painter, rect: Rect, pal: &Palette) {
    let blob = |centre: Pos2, radius: f32, c: Color32| {
        let mut m = Mesh::default();
        m.colored_vertex(centre, c);
        let n = 48;
        for i in 0..=n {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            m.colored_vertex(centre + vec2(a.cos(), a.sin() * 0.7) * radius, c.gamma_multiply(0.0));
        }
        for i in 1..=n as u32 {
            m.add_triangle(0, i, i + 1);
        }
        p.add(Shape::mesh(m));
    };
    let a = if pal.dark { 0.10 } else { 0.06 };
    blob(pos2(rect.left() + rect.width() * 0.2, rect.top() - 40.0), rect.width() * 0.55, pal.accent.gamma_multiply(a));
    blob(pos2(rect.right() - rect.width() * 0.05, rect.top() + rect.height() * 0.4), rect.width() * 0.4, partner(pal.accent).gamma_multiply(a * 0.6));
}

/// A second colour that pairs with `c` for gradients (hue turned a little).
pub fn partner(c: Color32) -> Color32 {
    let (r, g, b) = (c.r() as f32, c.g() as f32, c.b() as f32);
    let a = 35f32.to_radians();
    let (s, co) = a.sin_cos();
    let k = 1.0 / 3.0;
    let sq = (1.0f32 / 3.0).sqrt();
    let m = |x: f32| x.clamp(0.0, 255.0) as u8;
    let rot = |x: f32, y: f32, z: f32| co * x + (k * (1.0 - co) - sq * s) * y + (k * (1.0 - co) + sq * s) * z;
    Color32::from_rgb(m(rot(r, g, b)), m(rot(g, b, r)), m(rot(b, r, g)))
}

pub fn page_title(ui: &mut Ui, pal: &Palette, title: &str, subtitle: &str) {
    ui.label(egui::RichText::new(title).font(semibold(27.0)).color(pal.text));
    if !subtitle.is_empty() {
        ui.add_space(2.0);
        ui.label(egui::RichText::new(subtitle).font(regular(14.0)).color(pal.muted));
    }
    ui.add_space(18.0);
}

pub fn section(ui: &mut Ui, pal: &Palette, text: &str) {
    ui.add_space(22.0);
    ui.label(egui::RichText::new(text.to_uppercase()).font(semibold(11.5)).color(pal.faint));
    ui.add_space(8.0);
}

pub fn text_width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x)
}

pub fn one_line(ui: &Ui, text: &str, font: egui::FontId, color: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, width.max(10.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Wrapped text in one colour.
pub fn para(ui: &mut Ui, text: &str, size: f32, color: Color32) {
    ui.add(egui::Label::new(egui::RichText::new(text).font(regular(size)).color(color)).wrap());
}

// ------------------------------------------------------------ buttons

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

/// A themed button that can be disabled (faded, not clickable).
pub fn button(ui: &mut Ui, pal: &Palette, text: &str, kind: Kind, enabled: bool) -> Response {
    button_icon(ui, pal, None, text, kind, enabled)
}

pub fn button_icon(ui: &mut Ui, pal: &Palette, icon: Option<Glyph>, text: &str, kind: Kind, enabled: bool) -> Response {
    let font = semibold(13.0);
    let tw = text_width(ui, text, font.clone());
    let iw = if icon.is_some() { 20.0 } else { 0.0 };
    let size = vec2(tw + iw + 30.0, 34.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hover = ui.ctx().animate_bool_with_time(resp.id, enabled && resp.hovered(), 0.14);
    let (fill, fg) = match kind {
        Kind::Primary => (mix(pal.accent, Color32::WHITE, 0.12 * hover), pal.on_accent),
        Kind::Danger => (mix(pal.danger, Color32::WHITE, 0.12 * hover), Color32::WHITE),
        Kind::Secondary => (mix(mix(pal.surface, pal.background, 0.1), pal.text, 0.06 + 0.06 * hover), pal.text),
        Kind::Ghost => (pal.text.gamma_multiply(0.07 * hover), pal.text),
    };
    let a = if enabled { 1.0 } else { 0.4 };
    let rect = if resp.is_pointer_button_down_on() && enabled { rect.shrink(1.0) } else { rect };
    let p = ui.painter();
    if kind == Kind::Primary && enabled {
        glow(p, rect, 9.0, pal.accent.gamma_multiply(0.25 * hover), 14.0);
    }
    p.rect_filled(rect, corner(9.0), fill.gamma_multiply(a));
    if kind == Kind::Secondary {
        p.rect_stroke(rect, corner(9.0), Stroke::new(1.0, pal.border.gamma_multiply(a)), StrokeKind::Inside);
    }
    let x0 = rect.center().x - (tw + iw) / 2.0;
    if let Some(g) = icon {
        glyph(p, g, pos2(x0 + 8.0, rect.center().y), 13.0, fg.gamma_multiply(a));
    }
    p.text(pos2(x0 + iw, rect.center().y), Align2::LEFT_CENTER, text, font, fg.gamma_multiply(a));
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// An animated checkbox square. Returns true when clicked.
pub fn checkbox_at(ui: &mut Ui, pal: &Palette, rect: Rect, id: Id, checked: bool, reduced: bool) -> bool {
    let resp = ui.interact(rect.expand(4.0), id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = ui.ctx().animate_bool_with_time(id.with("anim"), checked, if reduced { 0.0 } else { 0.16 });
    let hover = ui.ctx().animate_bool_with_time(id.with("hover"), resp.hovered(), 0.12);
    let p = ui.painter();
    p.rect_filled(rect, corner(5.0), mix(pal.text.gamma_multiply(0.06 + 0.05 * hover), pal.accent, t));
    p.rect_stroke(rect, corner(5.0), Stroke::new(1.2, mix(mix(pal.border, pal.muted, 0.5 * hover), pal.accent, t)), StrokeKind::Inside);
    if t > 0.01 {
        let c = rect.center();
        let s = rect.width() / 16.0;
        // The tick draws itself in.
        let pts = [c + vec2(-4.5, 0.2) * s, c + vec2(-1.3, 3.3) * s, c + vec2(4.6, -3.4) * s];
        let len1 = (pts[1] - pts[0]).length();
        let len2 = (pts[2] - pts[1]).length();
        let shown = t * (len1 + len2);
        let mut line = vec![pts[0]];
        if shown <= len1 {
            line.push(pts[0] + (pts[1] - pts[0]) * (shown / len1));
        } else {
            line.push(pts[1]);
            line.push(pts[1] + (pts[2] - pts[1]) * ((shown - len1) / len2));
        }
        p.add(PathShape::line(line, Stroke::new(2.0 * s.max(0.8), pal.on_accent)));
    }
    resp.clicked()
}

/// Checkbox with a label after it, in the layout.
pub fn checkbox(ui: &mut Ui, pal: &Palette, value: &mut bool, label: &str, reduced: bool) -> bool {
    let font = regular(13.5);
    let w = 26.0 + text_width(ui, label, font.clone());
    let (rect, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    let id = ui.scope_id().with(("cb", label));
    let box_r = Rect::from_center_size(pos2(rect.left() + 9.0, rect.center().y), vec2(18.0, 18.0));
    let label_r = Rect::from_min_max(pos2(rect.left() + 22.0, rect.top()), rect.max);
    let clicked_label = ui.interact(label_r, id.with("label"), Sense::click()).clicked();
    let clicked = checkbox_at(ui, pal, box_r, id, *value, reduced) || clicked_label;
    ui.painter().text(pos2(rect.left() + 26.0, rect.center().y), Align2::LEFT_CENTER, label, font, pal.text);
    if clicked {
        *value = !*value;
    }
    clicked
}

// ------------------------------------------------------------ pills & badges

/// A small rounded label. Returns its width. `at` is its left-centre.
pub fn pill(ui: &Ui, p: &Painter, at: Pos2, text: &str, color: Color32, pal: &Palette) -> f32 {
    pill_icon(ui, p, at, None, text, color, pal)
}

/// A pill with a small icon before the text.
pub fn pill_icon(ui: &Ui, p: &Painter, at: Pos2, icon: Option<Glyph>, text: &str, color: Color32, pal: &Palette) -> f32 {
    let font = semibold(11.0);
    let iw = if icon.is_some() { 14.0 } else { 0.0 };
    let w = text_width(ui, text, font.clone()) + 16.0 + iw;
    let r = Rect::from_min_size(pos2(at.x, at.y - 10.0), vec2(w, 20.0));
    let fg = mix(color, pal.text, if pal.dark { 0.15 } else { 0.35 });
    p.rect_filled(r, corner(10.0), color.gamma_multiply(if pal.dark { 0.18 } else { 0.14 }));
    if let Some(g) = icon {
        glyph(p, g, pos2(r.left() + 13.0, r.center().y), 10.0, fg);
    }
    p.text(pos2(r.left() + 8.0 + iw, r.center().y), Align2::LEFT_CENTER, text, font, fg);
    w
}

pub const AMBER: Color32 = Color32::from_rgb(245, 166, 35);

pub fn risk_color(r: Risk, pal: &Palette) -> Color32 {
    match r {
        Risk::Safe => pal.success,
        Risk::Moderate => AMBER,
        Risk::Advanced => pal.danger,
    }
}

#[allow(clippy::too_many_arguments)]
/// The badges every actionable item carries. Returns the width used.
pub fn item_badges(ui: &Ui, p: &Painter, at: Pos2, pal: &Palette, risk: Risk, reversible: bool, reduces_security: bool, evidence: Evidence) -> f32 {
    let mut x = at.x;
    x += pill(ui, p, pos2(x, at.y), risk.label(), risk_color(risk, pal), pal) + 6.0;
    x += pill(ui, p, pos2(x, at.y), if reversible { "Reversible" } else { "One-way" }, if reversible { pal.muted } else { AMBER }, pal) + 6.0;
    if reduces_security {
        x += pill_icon(ui, p, pos2(x, at.y), Some(Glyph::Warn), "Lowers security", pal.danger, pal) + 6.0;
    }
    match evidence {
        Evidence::Solid => {}
        Evidence::Mixed => x += pill(ui, p, pos2(x, at.y), "Mixed evidence", AMBER, pal) + 6.0,
        Evidence::Weak => x += pill(ui, p, pos2(x, at.y), "Weak evidence", pal.muted, pal) + 6.0,
    }
    x - at.x
}

// ------------------------------------------------------------ banners

/// A full-width notice with an icon, text and an optional button. Returns true when the button is clicked.
pub fn banner(ui: &mut Ui, pal: &Palette, icon: Glyph, color: Color32, title: &str, text: &str, button: Option<&str>) -> bool {
    let mut clicked = false;
    egui::Frame::new()
        .fill(mix(card_fill(pal), color, if pal.dark { 0.10 } else { 0.07 }))
        .stroke(Stroke::new(1.0, mix(pal.border, color, 0.35)))
        .corner_radius(corner(12.0))
        .inner_margin(egui::Margin { left: 50, right: 16, top: 12, bottom: 12 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let r = ui.max_rect();
            ui.horizontal(|ui| {
                let btn_w = button.map_or(0.0, |b| text_width(ui, b, semibold(13.0)) + 44.0);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - btn_w).max(120.0));
                    ui.label(egui::RichText::new(title).font(semibold(14.0)).color(pal.text));
                    if !text.is_empty() {
                        para(ui, text, 12.5, pal.muted);
                    }
                });
                if let Some(b) = button {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        clicked = self::button(ui, pal, b, Kind::Secondary, true).clicked();
                    });
                }
            });
            let c = pos2(r.left() - 26.0, r.top() + 11.0);
            ui.painter().circle_filled(c, 14.0, color.gamma_multiply(0.18));
            glyph(ui.painter(), icon, c, 14.0, color);
        });
    clicked
}

// ------------------------------------------------------------ skeletons

/// A placeholder block with a soft light sweeping across it, for content that's loading.
pub fn skeleton(p: &Painter, rect: Rect, pal: &Palette, now: f64, reduced: bool) {
    let base = pal.text.gamma_multiply(if pal.dark { 0.06 } else { 0.07 });
    p.rect_filled(rect, corner(8.0f32.min(rect.height() / 2.0)), base);
    if reduced {
        return;
    }
    // A feathered band, 1.6 s per sweep, sliding left to right.
    let span = rect.width() + 260.0;
    let x = rect.left() - 130.0 + ((now % 1.6) / 1.6) as f32 * span;
    let band = 120.0;
    let hi = pal.text.gamma_multiply(if pal.dark { 0.07 } else { 0.10 });
    let clip = p.with_clip_rect(rect.shrink2(vec2(2.0, 0.0)));
    let mut m = Mesh::default();
    let (t, b) = (rect.top(), rect.bottom());
    for (i, (dx, c)) in [(-band, Color32::TRANSPARENT), (0.0, hi), (band, Color32::TRANSPARENT)].iter().enumerate() {
        m.colored_vertex(pos2(x + dx, t), *c);
        m.colored_vertex(pos2(x + dx, b), *c);
        if i > 0 {
            let k = (i as u32) * 2;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k, k + 1);
        }
    }
    clip.add(Shape::mesh(m));
}

// ------------------------------------------------------------ glyphs

// Some icons are for pages arriving in later milestones.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Rocket,
    Package,
    Bolt,
    Broom,
    Treemap,
    Trash,
    Power,
    Clock,
    Gear,
    Shield,
    Check,
    Close,
    Undo,
    Info,
    Warn,
    Chevron,
    Flask,
    Restore,
    Folder,
    Desktop,
    Pin,
}

/// Line icons drawn so they stay sharp at any size. `s` is about 16.
pub fn glyph(p: &Painter, g: Glyph, c: Pos2, s: f32, color: Color32) {
    use std::f32::consts::{PI, TAU};
    let k = s / 16.0;
    let w = 1.6 * k.max(0.9);
    let st = Stroke::new(w, color);
    let at = |x: f32, y: f32| pos2(c.x + x * k, c.y + y * k);
    let rr = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(at(x0, y0), at(x1, y1));
    let line = |pts: &[(f32, f32)]| Shape::line(pts.iter().map(|(x, y)| at(*x, *y)).collect(), st);
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| -> Vec<Pos2> {
        (0..=24).map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / 24.0;
            at(cx + a.cos() * r, cy + a.sin() * r)
        }).collect()
    };
    match g {
        Glyph::Rocket => {
            p.add(line(&[(0.0, -7.5), (3.2, -3.0), (3.2, 3.0), (-3.2, 3.0), (-3.2, -3.0), (0.0, -7.5)]));
            p.circle_stroke(at(0.0, -1.5), 1.3 * k, st);
            p.add(line(&[(-3.2, 0.5), (-6.0, 3.5), (-3.2, 3.0)]));
            p.add(line(&[(3.2, 0.5), (6.0, 3.5), (3.2, 3.0)]));
            p.add(line(&[(-1.4, 5.0), (0.0, 7.5), (1.4, 5.0)]));
        }
        Glyph::Package => {
            p.add(line(&[(0.0, -7.0), (6.5, -3.5), (6.5, 3.5), (0.0, 7.0), (-6.5, 3.5), (-6.5, -3.5), (0.0, -7.0)]));
            p.add(line(&[(-6.5, -3.5), (0.0, 0.0), (6.5, -3.5)]));
            p.add(line(&[(0.0, 0.0), (0.0, 7.0)]));
            p.add(line(&[(-3.2, -5.3), (3.3, -1.7)]));
        }
        Glyph::Bolt => {
            p.add(Shape::closed_line(vec![at(1.5, -7.5), at(-5.0, 1.0), at(-0.5, 1.0), at(-1.5, 7.5), at(5.0, -1.0), at(0.5, -1.0)], st));
        }
        Glyph::Broom => {
            p.add(line(&[(6.0, -7.0), (0.5, -0.5)]));
            p.add(Shape::closed_line(vec![at(-0.5, -2.0), at(3.0, 1.5), at(-1.5, 7.0), at(-7.0, 1.5)], st));
            p.add(line(&[(-4.4, 4.4), (-1.8, 1.8)]));
        }
        Glyph::Treemap => {
            p.rect_stroke(rr(-7.0, -6.5, 7.0, 6.5), corner(2.0 * k), st, StrokeKind::Middle);
            p.add(line(&[(-1.0, -6.5), (-1.0, 6.5)]));
            p.add(line(&[(-1.0, 0.5), (7.0, 0.5)]));
            p.add(line(&[(3.0, 0.5), (3.0, 6.5)]));
        }
        Glyph::Trash => {
            p.add(line(&[(-6.5, -4.5), (6.5, -4.5)]));
            p.add(line(&[(-2.5, -4.5), (-2.0, -7.0), (2.0, -7.0), (2.5, -4.5)]));
            p.add(line(&[(-5.0, -4.5), (-4.0, 7.0), (4.0, 7.0), (5.0, -4.5)]));
            p.add(line(&[(-1.6, -1.5), (-1.3, 4.5)]));
            p.add(line(&[(1.6, -1.5), (1.3, 4.5)]));
        }
        Glyph::Power => {
            p.add(Shape::line(arc(0.0, 0.5, 6.0, -PI / 2.0 + 0.7, -PI / 2.0 + TAU - 0.7), st));
            p.add(line(&[(0.0, -7.5), (0.0, -0.5)]));
        }
        Glyph::Clock => {
            p.circle_stroke(c, 7.0 * k, st);
            p.add(line(&[(0.0, -4.0), (0.0, 0.0), (3.0, 2.0)]));
        }
        Glyph::Gear => {
            p.circle_stroke(c, 4.6 * k, st);
            p.circle_stroke(c, 1.6 * k, Stroke::new(w * 0.9, color));
            for i in 0..8 {
                let a = i as f32 * TAU / 8.0;
                let (sn, cs) = a.sin_cos();
                p.line_segment([at(cs * 5.6, sn * 5.6), at(cs * 7.6, sn * 7.6)], Stroke::new(w * 1.25, color));
            }
        }
        Glyph::Shield => {
            let mut pts = vec![at(0.0, -7.5), at(6.0, -5.0), at(6.0, 0.0)];
            pts.extend(arc(0.0, 0.0, 6.0, 0.0, PI / 2.0).into_iter().skip(1).map(|q| pos2(q.x, q.y + (q.y - at(0.0, 0.0).y) * 0.25)));
            pts.extend(arc(0.0, 0.0, 6.0, PI / 2.0, PI).into_iter().skip(1).map(|q| pos2(q.x, q.y + (q.y - at(0.0, 0.0).y) * 0.25)));
            pts.extend([at(-6.0, -5.0), at(0.0, -7.5)]);
            p.add(Shape::line(pts, st));
        }
        Glyph::Check => {
            p.add(line(&[(-5.5, 0.5), (-1.8, 4.2), (5.5, -4.0)]));
        }
        Glyph::Close => {
            p.add(line(&[(-5.0, -5.0), (5.0, 5.0)]));
            p.add(line(&[(5.0, -5.0), (-5.0, 5.0)]));
        }
        Glyph::Undo => {
            p.add(Shape::line(arc(0.5, 1.5, 5.5, -PI * 0.95, PI * 0.55), st));
            p.add(line(&[(-6.5, -3.5), (-5.0, 1.0), (-1.0, -0.5)]));
        }
        Glyph::Info => {
            p.circle_stroke(c, 7.0 * k, st);
            p.add(line(&[(0.0, -0.5), (0.0, 4.0)]));
            p.circle_filled(at(0.0, -3.5), 1.1 * k, color);
        }
        Glyph::Warn => {
            p.add(Shape::closed_line(vec![at(0.0, -7.0), at(7.5, 6.0), at(-7.5, 6.0)], st));
            p.add(line(&[(0.0, -2.0), (0.0, 2.0)]));
            p.circle_filled(at(0.0, 4.0), 1.0 * k, color);
        }
        Glyph::Chevron => {
            p.add(line(&[(-2.0, -5.0), (3.0, 0.0), (-2.0, 5.0)]));
        }
        Glyph::Flask => {
            p.add(line(&[(-2.5, -7.0), (2.5, -7.0)]));
            p.add(line(&[(-1.8, -7.0), (-1.8, -2.0), (-6.5, 6.0), (6.5, 6.0), (1.8, -2.0), (1.8, -7.0)]));
            p.add(line(&[(-4.2, 2.0), (4.2, 2.0)]));
        }
        Glyph::Restore => {
            p.add(Shape::line(arc(0.0, 0.0, 6.5, -PI * 0.9, PI * 0.75), st));
            p.add(line(&[(-7.5, -5.0), (-6.4, -1.3), (-2.8, -2.4)]));
            p.add(line(&[(0.0, -3.0), (0.0, 0.5), (2.5, 2.0)]));
        }
        Glyph::Folder => {
            p.add(Shape::closed_line(vec![at(-7.0, -5.5), at(-2.0, -5.5), at(0.0, -3.5), at(7.0, -3.5), at(7.0, 6.0), at(-7.0, 6.0)], st));
        }
        Glyph::Desktop => {
            p.rect_stroke(rr(-7.5, -6.5, 7.5, 4.0), corner(1.8 * k), st, StrokeKind::Middle);
            p.add(line(&[(-3.0, 7.0), (3.0, 7.0)]));
            p.add(line(&[(0.0, 4.0), (0.0, 7.0)]));
            for (x, y) in [(-4.2, -3.4), (-4.2, 0.6), (-0.4, -3.4)] {
                p.rect_filled(rr(x - 1.3, y - 1.3, x + 1.3, y + 1.3), corner(0.6 * k), color);
            }
        }
        Glyph::Pin => {
            p.add(Shape::closed_line(vec![at(-3.5, -7.0), at(3.5, -7.0), at(2.5, -1.5), at(5.0, 1.5), at(-5.0, 1.5), at(-2.5, -1.5)], st));
            p.add(line(&[(0.0, 1.5), (0.0, 7.5)]));
        }
    }
}
