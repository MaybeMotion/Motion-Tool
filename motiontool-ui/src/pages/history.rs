//! History: every change MotionTool made, what it replaced, Undo selected /
//! Undo all, and System Restore points.

use eframe::egui::{self, pos2, vec2, Align2, Id, Rect, Sense, Stroke, Ui};
use motion_ui::style::{mix, regular, semibold};
use motiontool_core::history::{Before, Engine};
use motiontool_core::system::WindowsSystem;
use motiontool_core::{format, restore};

use crate::app::{JobKind, ToolApp};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, checkbox_at, corner, glyph, one_line, para, pill, section, skeleton, Glyph, Kind, AMBER};

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    ui::page_title(ui, &pal, "History", "Every change MotionTool makes is recorded with what it replaced, so you can put it back.");

    restore_points(app, ui, now);

    section(ui, &pal, "Changes");
    let active: Vec<u64> = app.history.entries.iter().filter(|e| e.is_active()).map(|e| e.id).collect();
    let undoing = app.busy(JobKind::Undo) || app.busy(JobKind::Apply);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let n = app.history.selected.len();
        let label = if n > 0 { format!("Undo selected ({n})") } else { "Undo selected".into() };
        if button_icon(ui, &pal, Some(Glyph::Undo), &label, Kind::Primary, n > 0 && !undoing).clicked() {
            let ids: Vec<u64> = app.history.selected.iter().copied().collect();
            app.ask_undo(ids, now);
        }
        if button(ui, &pal, "Undo all", Kind::Secondary, !active.is_empty() && !undoing).clicked() {
            app.ask_undo(active.clone(), now);
        }
        let undone = app.history.entries.len() - active.len();
        if button(ui, &pal, "Clear undone", Kind::Ghost, undone > 0).clicked() {
            let sys = WindowsSystem;
            match Engine::standard(&sys).clear_undone() {
                Ok(n) => app.toasts.push(ToastKind::Success, &format!("Removed {} from the list", format::count(n, "undone entry", "undone entries")), now),
                Err(e) => app.toasts.push(ToastKind::Error, &e.to_string(), now),
            }
            app.reload_history(now);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if button_icon(ui, &pal, Some(Glyph::Flask), "Try the undo engine", Kind::Ghost, !undoing).clicked() {
                app.ask_self_test(now);
            }
        });
    });
    ui.add_space(12.0);

    if let Some(err) = app.history.error.clone() {
        ui::banner(ui, &pal, Glyph::Warn, pal.danger, "Couldn't read the history file", &err, None);
        return;
    }
    if app.history.entries.is_empty() {
        card(ui, &pal, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(18.0);
                let (r, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 28.0, pal.accent.gamma_multiply(0.12));
                glyph(ui.painter(), Glyph::Clock, r.center(), 24.0, pal.accent);
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Nothing changed yet").font(semibold(16.0)).color(pal.text));
                ui.add_space(2.0);
                para(ui, "Tweaks, presets, profile runs and undo test changes all show up here.", 13.0, pal.muted);
                ui.add_space(18.0);
            });
        });
        return;
    }

    let entries = app.history.entries.clone();
    for (i, e) in entries.iter().enumerate() {
        // Rows cascade in when the page opens.
        let appear = motion_ui::anim::ease_out_cubic(motion_ui::anim::progress(now, app.route_since + 0.03 * i.min(12) as f64, 0.35, reduced));
        if appear < 1.0 {
            ui.ctx().request_repaint();
        }
        ui.add_space(8.0 * (1.0 - appear));
        let expanded = app.history.expanded.contains(&e.id);
        let selected = app.history.selected.contains(&e.id);
        let open_t = ui.ctx().animate_bool_with_time(Id::unique(("hist-open", e.id)), expanded, if reduced { 0.0 } else { 0.25 });
        let fill = if selected { mix(ui::card_fill(&pal), pal.accent, 0.08) } else { ui::card_fill(&pal) };
        egui::Frame::new()
            .fill(fill.gamma_multiply(appear))
            .stroke(Stroke::new(1.0, if selected { mix(pal.border, pal.accent, 0.5) } else { pal.border }))
            .corner_radius(corner(12.0))
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (row, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let p = ui.painter().clone();
                if e.is_active() {
                    let cb = Rect::from_center_size(pos2(row.left() + 10.0, row.center().y), vec2(18.0, 18.0));
                    if checkbox_at(ui, &pal, cb, Id::unique(("hist-sel", e.id)), selected, reduced) {
                        if selected {
                            app.history.selected.remove(&e.id);
                        } else {
                            app.history.selected.insert(e.id);
                        }
                    }
                } else {
                    glyph(&p, Glyph::Undo, pos2(row.left() + 10.0, row.center().y), 13.0, pal.faint);
                }
                let x = row.left() + 34.0;
                let title_col = if e.is_active() { pal.text } else { pal.muted };
                let g = one_line(ui, &e.title, semibold(14.5), title_col, row.width() - 360.0);
                p.galley(pos2(x, row.top() + 2.0), g, title_col);
                let when = e.time.get(..16).unwrap_or(&e.time).replace('T', " ");
                let sub = format!("#{} · {} · {} · {}", e.id, when, format::count(e.changes.len(), "change", "changes"), e.source);
                p.text(pos2(x, row.top() + 30.0), Align2::LEFT_CENTER, sub, regular(12.0), pal.faint);

                // Status pills on the right.
                let mut right = row.right() - 26.0;
                let mut pills: Vec<(&str, egui::Color32)> = Vec::new();
                if e.pending {
                    pills.push(("Interrupted", AMBER));
                } else if e.is_active() {
                    pills.push(("Active", pal.success));
                } else {
                    pills.push(("Undone", pal.muted));
                }
                if e.restore_point.is_some() {
                    pills.push(("Restore point", pal.accent));
                }
                for (text, c) in pills {
                    let w = ui::text_width(ui, text, semibold(11.0)) + 16.0;
                    right -= w;
                    pill(ui, &p, pos2(right, row.center().y), text, c, &pal);
                    right -= 6.0;
                }
                let chev = pos2(row.right() - 8.0, row.center().y);
                let rot = open_t * std::f32::consts::FRAC_PI_2;
                // Rotated chevron.
                let k = 0.8;
                let pts = [(-2.0f32, -5.0f32), (3.0, 0.0), (-2.0, 5.0)].map(|(x, y)| {
                    let (s, c) = rot.sin_cos();
                    chev + vec2(x * c - y * s, x * s + y * c) * k
                });
                p.add(egui::Shape::line(pts.to_vec(), Stroke::new(1.5, pal.muted)));
                if resp.clicked() {
                    if expanded {
                        app.history.expanded.remove(&e.id);
                    } else {
                        app.history.expanded.insert(e.id);
                    }
                }

                if open_t > 0.0 {
                    // The recorded changes, growing open.
                    let full_h = e.changes.len() as f32 * 40.0 + 14.0 + if e.restore_point.is_some() { 22.0 } else { 0.0 };
                    let h = full_h * open_t;
                    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
                    let clip = ui.painter().with_clip_rect(area);
                    let mut y = area.top() + 10.0;
                    if let Some(rp) = &e.restore_point {
                        clip.text(pos2(area.left() + 34.0, y + 6.0), Align2::LEFT_CENTER, format!("Restore point made first: {rp}"), regular(12.0), pal.accent);
                        y += 22.0;
                    }
                    for c in &e.changes {
                        clip.hline(area.x_range(), y - 4.0, Stroke::new(1.0, pal.border.gamma_multiply(0.5)));
                        let target = one_line(ui, &c.action.label(), semibold(12.5), pal.text, area.width() - 40.0);
                        clip.galley(pos2(area.left() + 34.0, y), target, pal.text);
                        let before = match &c.before {
                            Before::Reg { value, .. } => value.as_ref().map_or("(not set)".into(), |v| v.to_string()),
                            Before::Service { start } => start.label().to_string(),
                            Before::Task { enabled } => (if *enabled { "Enabled" } else { "Disabled" }).to_string(),
                            Before::Setting { value } => match &c.action {
                                motiontool_core::history::Action::Setting { knob, .. } => knob.show(value),
                                _ => value.clone(),
                            },
                            Before::Desktop { snapshot } => motiontool_core::desktop::Snapshot::parse(snapshot).map(|s| s.describe()).unwrap_or_default(),
                        };
                        let after = match &c.action {
                            motiontool_core::history::Action::RegSet { value, .. } => value.to_string(),
                            motiontool_core::history::Action::RegDelete { .. } => "(deleted)".into(),
                            motiontool_core::history::Action::ServiceStart { start, .. } => start.label().to_string(),
                            motiontool_core::history::Action::TaskEnabled { enabled, .. } => (if *enabled { "Enabled" } else { "Disabled" }).to_string(),
                            motiontool_core::history::Action::Setting { knob, value } => knob.show(value),
                            motiontool_core::history::Action::DesktopLayout { snapshot } => motiontool_core::desktop::Snapshot::parse(snapshot).map(|s| s.describe()).unwrap_or_default(),
                        };
                        let line = format!("was {before}   →   set to {after}");
                        let g = one_line(ui, &line, egui::FontId::monospace(11.5), pal.muted, area.width() - 40.0);
                        clip.galley(pos2(area.left() + 34.0, y + 18.0), g, pal.muted);
                        y += 40.0;
                    }
                    if open_t < 1.0 {
                        ui.ctx().request_repaint();
                    }
                }
            });
        ui.add_space(8.0);
    }
}

fn restore_points(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    section(ui, &pal, "Restore points");
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 20.0, pal.accent.gamma_multiply(0.14));
            glyph(ui.painter(), Glyph::Restore, r.center(), 18.0, pal.accent);
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("System Restore").font(semibold(15.0)).color(pal.text));
                let text = if app.settings.auto_restore_point {
                    "MotionTool makes one automatically before tweaks, batch uninstalls and profile runs."
                } else {
                    "Automatic restore points are off (Settings › Safety)."
                };
                para(ui, text, 12.5, pal.muted);
            });
        });
        ui.add_space(12.0);

        if app.restore.protection_off {
            if ui::banner(
                ui,
                &pal,
                Glyph::Warn,
                AMBER,
                &format!("System Protection is off for {}", restore::system_drive()),
                "Windows can't make restore points until it's on. Turning it on reserves a little disk space for them.",
                Some("Turn it on"),
            ) {
                let mut d = Dialog::new(
                    DialogKind::EnableProtection,
                    "Turn on System Protection?".into(),
                    format!("Runs Enable-ComputerRestore for {}\\ so Windows can keep restore points. You can turn it off again in System Properties › System Protection.", restore::system_drive()),
                    Vec::new(),
                    now,
                );
                d.confirm = "Turn on".into();
                d.restore_point_available = false;
                app.dialog = Some(d);
            }
            ui.add_space(10.0);
        }

        let creating = app.busy(JobKind::CreateRestore) || app.busy(JobKind::EnableProtection);
        let listing = app.busy(JobKind::ListRestore);
        if !app.elevated {
            para(ui, "Listing and creating restore points needs admin rights.", 12.5, pal.faint);
        } else if listing && app.restore.points.is_none() {
            for i in 0..3 {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
                skeleton(ui.painter(), Rect::from_min_size(r.min + vec2(0.0, 5.0), vec2(r.width() * (0.75 - i as f32 * 0.12), 18.0)), &pal, now, reduced);
                ui.ctx().request_repaint();
            }
        } else if let Some(err) = &app.restore.error {
            para(ui, &format!("Couldn't list restore points: {err}"), 12.5, pal.danger);
        } else if let Some(points) = &app.restore.points {
            if points.is_empty() {
                para(ui, "No restore points yet.", 12.5, pal.faint);
            }
            for rp in points.iter().take(6) {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
                let p = ui.painter();
                let ours = rp.description.starts_with("MotionTool");
                p.circle_filled(pos2(r.left() + 6.0, r.center().y), 3.0, if ours { pal.accent } else { pal.faint });
                let g = one_line(ui, &rp.description, regular(13.0), pal.text, r.width() - 190.0);
                p.galley(pos2(r.left() + 18.0, r.center().y - g.size().y / 2.0), g, pal.text);
                p.text(pos2(r.right(), r.center().y), Align2::RIGHT_CENTER, &rp.created, regular(12.0), pal.muted);
            }
            if points.len() > 6 {
                para(ui, &format!("…and {} older", points.len() - 6), 12.0, pal.faint);
            }
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let label = if creating { "Creating…" } else { "Create restore point" };
            if button_icon(ui, &pal, Some(Glyph::Restore), label, Kind::Primary, app.elevated && !creating).clicked() {
                app.start_job(JobKind::CreateRestore, now);
            }
            if button(ui, &pal, "Refresh", Kind::Secondary, app.elevated && !listing).clicked() {
                app.start_job(JobKind::ListRestore, now);
            }
            if button(ui, &pal, "Open System Restore", Kind::Ghost, true).clicked() {
                if let Err(e) = restore::open_rstrui() {
                    app.toasts.push(ToastKind::Error, &e.to_string(), now);
                }
            }
        });
    });
}
