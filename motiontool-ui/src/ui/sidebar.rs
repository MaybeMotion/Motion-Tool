//! The sidebar: logo, the nine pages with a highlight that glides between
//! them, and status pills (admin, dry run, running jobs) at the bottom.

use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Rect, Sense, Ui};
use motion_ui::style::{mix, regular, semibold};

use super::{corner, glow, glyph, Glyph, AMBER};
use crate::app::{Route, ToolApp};

impl ToolApp {
    pub fn sidebar(&mut self, ui: &mut Ui, now: f64) {
        let pal = self.look.pal.clone();
        let full = ui.max_rect();
        let p = ui.painter().clone();
        let reduced = self.reduced();

        let logo = Rect::from_min_size(pos2(full.left() + 6.0, full.top() + 24.0), vec2(34.0, 34.0));
        glow(&p, logo.shrink(4.0), 10.0, pal.accent.gamma_multiply(0.25), 16.0);
        p.image(self.brand.id(), logo, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        p.text(pos2(logo.right() + 11.0, logo.center().y - 7.0), Align2::LEFT_CENTER, "MotionTool", semibold(16.5), pal.text);
        p.text(pos2(logo.right() + 11.0, logo.center().y + 10.0), Align2::LEFT_CENTER, "Optimise · Clean · Install", regular(11.5), pal.faint);

        let top = full.top() + 86.0;
        let item_h = 38.0;
        let gap = 3.0;
        // A small gap before History and Settings, which aren't tools.
        let y_of = |i: usize| top + i as f32 * (item_h + gap) + if i >= 7 { 18.0 } else { 0.0 };
        let selected = Route::ALL.iter().position(|r| *r == self.route).unwrap_or(0);
        let target_y = y_of(selected);
        let y = ui.ctx().animate_value_with_time(Id::unique("nav-highlight"), target_y, if reduced { 0.0 } else { 0.28 });
        let hl = Rect::from_min_size(pos2(full.left(), y), vec2(full.width(), item_h));
        p.rect_filled(hl, corner(10.0), pal.selection);
        if !pal.bold_selection {
            p.rect_filled(Rect::from_min_size(pos2(hl.left(), hl.top() + 10.0), vec2(3.0, item_h - 20.0)), corner(2.0), pal.accent);
        }
        p.hline(full.x_range().shrink(8.0), y_of(7) - 10.0, egui::Stroke::new(1.0, pal.border.gamma_multiply(0.7)));

        for (i, route) in Route::ALL.iter().enumerate() {
            let r = Rect::from_min_size(pos2(full.left(), y_of(i)), vec2(full.width(), item_h));
            let resp = ui.interact(r, Id::unique(("nav", i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            let hover = ui.ctx().animate_bool_with_time(resp.id, resp.hovered(), 0.14);
            let on = self.route == *route;
            if hover > 0.0 && !on {
                p.rect_filled(r, corner(10.0), pal.selection.gamma_multiply(0.5 * hover));
            }
            let colour = if on { pal.selection_text } else { mix(pal.muted, pal.text, hover) };
            let icon_colour = if on && !pal.bold_selection { pal.accent } else { colour };
            glyph(&p, route.glyph(), pos2(r.left() + 22.0, r.center().y), 15.0, icon_colour);
            p.text(pos2(r.left() + 42.0 + 2.0 * hover, r.center().y), Align2::LEFT_CENTER, route.label(), semibold(14.0), colour);
            if *route == Route::History {
                let active = self.history.entries.iter().filter(|e| e.is_active()).count();
                if active > 0 {
                    let t = active.to_string();
                    let w = super::text_width(ui, &t, semibold(11.0)) + 12.0;
                    let b = Rect::from_min_size(pos2(r.right() - w - 10.0, r.center().y - 9.0), vec2(w, 18.0));
                    p.rect_filled(b, corner(9.0), pal.text.gamma_multiply(0.08));
                    p.text(b.center(), Align2::CENTER_CENTER, t, semibold(11.0), pal.muted);
                }
            }
            if resp.clicked() {
                self.go(*route, now);
            }
        }

        // Status at the bottom: running jobs, dry run, admin.
        let mut y = full.bottom() - 18.0;
        let status = |icon: Glyph, text: &str, color: Color32, y: &mut f32| {
            let r = Rect::from_min_size(pos2(full.left(), *y - 30.0), vec2(full.width(), 30.0));
            p.rect_filled(r, corner(9.0), color.gamma_multiply(if pal.dark { 0.10 } else { 0.08 }));
            glyph(&p, icon, pos2(r.left() + 18.0, r.center().y), 12.5, color);
            p.text(pos2(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER, text, semibold(12.0), mix(color, pal.text, 0.35));
            *y -= 36.0;
        };
        if self.elevated {
            status(Glyph::Shield, "Administrator", pal.success, &mut y);
        } else {
            status(Glyph::Shield, "Not admin: read-only", AMBER, &mut y);
        }
        if self.settings.dry_run {
            status(Glyph::Flask, "Dry run: no changes", pal.accent, &mut y);
        }
        if let Some(job) = self.jobs.first() {
            let label = if job.task.label.is_empty() { "Working…".to_string() } else { job.task.label.clone() };
            let r = Rect::from_min_size(pos2(full.left(), y - 30.0), vec2(full.width(), 30.0));
            p.rect_filled(r, corner(9.0), pal.text.gamma_multiply(0.05));
            spinner(&p, pos2(r.left() + 18.0, r.center().y), 6.0, pal.accent, now, reduced);
            let g = super::one_line(ui, &label, regular(12.0), pal.muted, r.width() - 44.0);
            p.galley(pos2(r.left() + 34.0, r.center().y - g.size().y / 2.0), g, pal.muted);
        }
    }
}

/// A soft rotating arc.
pub fn spinner(p: &egui::Painter, c: egui::Pos2, r: f32, color: Color32, now: f64, reduced: bool) {
    p.circle_stroke(c, r, egui::Stroke::new(2.0, color.gamma_multiply(0.2)));
    let start = if reduced { 0.0 } else { (now * 5.0) as f32 };
    let pts: Vec<_> = (0..=20).map(|i| {
        let a = start + i as f32 / 20.0 * 4.2;
        c + vec2(a.cos(), a.sin()) * r
    }).collect();
    p.add(egui::Shape::line(pts, egui::Stroke::new(2.0, color)));
}
