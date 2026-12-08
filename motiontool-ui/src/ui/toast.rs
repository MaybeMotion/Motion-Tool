//! Toasts: short notes that rise in at the bottom, stack, and fade away.

use eframe::egui::{self, pos2, vec2, Id, Rect, Stroke, StrokeKind};
use motion_ui::anim;
use motion_ui::style::{mix, semibold, Palette};

use super::{corner, glyph, Glyph};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

struct Toast {
    kind: ToastKind,
    text: String,
    since: f64,
}

#[derive(Default)]
pub struct Toasts {
    list: Vec<Toast>,
    /// Extra space below the stack (the Space Explorer selection bar).
    pub lift: f32,
}

impl Toasts {
    pub fn push(&mut self, kind: ToastKind, text: &str, now: f64) {
        tracing::info!("toast: {text}");
        self.list.push(Toast { kind, text: text.to_string(), since: now.max(0.0) });
        if self.list.len() > 4 {
            self.list.remove(0);
        }
    }

    fn life(t: &Toast) -> f64 {
        match t.kind {
            ToastKind::Error => 7.0,
            _ => 4.0,
        }
    }

    pub fn draw(&mut self, ctx: &egui::Context, pal: &Palette, now: f64, reduced: bool, sidebar: f32) {
        self.list.retain(|t| now - t.since < Self::life(t));
        if self.list.is_empty() {
            return;
        }
        ctx.request_repaint();
        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::unique("toasts")));
        let mut bottom = screen.bottom() - 26.0 - self.lift;
        for t in self.list.iter().rev() {
            let life = Self::life(t);
            let t_in = anim::ease_out_back(anim::progress(now, t.since, 0.38, reduced));
            let t_out = 1.0 - anim::ease_in_cubic(anim::progress(now, t.since + life - 0.35, 0.35, reduced));
            let a = t_out.min(anim::progress(now, t.since, 0.25, reduced));
            let colour = match t.kind {
                ToastKind::Info => pal.accent,
                ToastKind::Success => pal.success,
                ToastKind::Error => pal.danger,
            };
            let icon = match t.kind {
                ToastKind::Info => Glyph::Info,
                ToastKind::Success => Glyph::Check,
                ToastKind::Error => Glyph::Warn,
            };
            let max_w = (screen.width() - sidebar - 120.0).clamp(260.0, 640.0);
            let g = painter.layout(t.text.clone(), semibold(13.5), pal.text, max_w - 70.0);
            let size = vec2(g.size().x + 64.0, (g.size().y + 24.0).max(46.0));
            let centre_x = screen.center().x + sidebar / 2.0;
            let rise = 26.0 * (1.0 - t_in);
            let r = Rect::from_min_size(pos2(centre_x - size.x / 2.0, bottom - size.y + rise), size);
            let rad = corner(23.0f32.min(size.y / 2.0));
            painter.add(egui::Shadow { offset: [0, 8], blur: 26, spread: 0, color: pal.shadow.gamma_multiply(a) }.as_shape(r, rad));
            painter.rect_filled(r, rad, mix(pal.background, pal.surface, 0.9).gamma_multiply(a));
            painter.rect_stroke(r, rad, Stroke::new(1.0, mix(pal.border, colour, 0.3).gamma_multiply(a)), StrokeKind::Inside);
            let ic = pos2(r.left() + 25.0, r.center().y);
            painter.circle_filled(ic, 12.0, colour.gamma_multiply(0.18 * a));
            glyph(&painter, icon, ic, 12.0, colour.gamma_multiply(a));
            painter.galley(pos2(r.left() + 46.0, r.center().y - g.size().y / 2.0), g, pal.text.gamma_multiply(a));
            bottom = r.top() - 10.0 * a;
        }
    }
}
