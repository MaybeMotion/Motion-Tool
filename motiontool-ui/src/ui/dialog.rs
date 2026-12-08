//! The confirm dialog: shows exactly what will change (before → after) and
//! asks before anything happens. It fades the page behind it and opens with a
//! soft scale-up.

use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Sense, Stroke};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold};
use motiontool_core::history::{Action, DiffLine};

use super::{button, checkbox, corner, glyph, para, Glyph, Kind, AMBER};
use crate::app::ToolApp;

#[derive(Clone)]
pub enum DialogKind {
    Undo(Vec<u64>),
    SelfTest(Vec<Action>),
    EnableProtection,
    Apps { op: motiontool_core::apps::Op, ids: Vec<String> },
    Tweaks(Vec<String>),
    /// A few History steps (switch power plan, set DNS).
    Settings { title: String, source: String, actions: Vec<Action> },
    /// A one-off fix from fixes.rs.
    Fix(String),
    /// Recycle or delete what's selected in Space Explorer.
    SpaceRemove { paths: Vec<std::path::PathBuf>, permanent: bool },
    /// Move what's selected in Space Explorer.
    SpaceMove { paths: Vec<std::path::PathBuf>, dest: std::path::PathBuf },
    /// Clean these cleaner items.
    Clean(Vec<String>),
    /// Uninstall these apps (by id), quietly where possible.
    Uninstall { ids: Vec<String>, quiet: bool },
    /// Remove the leftovers ticked on the Uninstaller page.
    RemoveLeftovers,
    /// Run the Fresh Install wizard with the reviewed plan.
    FreshRun,
    /// Restart Windows.
    Restart,
}

pub struct Dialog {
    pub kind: DialogKind,
    pub title: String,
    pub summary: String,
    pub lines: Vec<DiffLine>,
    pub confirm: String,
    pub danger: bool,
    /// "Create a restore point first" (ticked).
    pub restore_point: bool,
    /// Whether that option is offered at all.
    pub restore_point_available: bool,
    /// Why it can't go ahead (shown instead of the confirm button).
    pub blocked: Option<String>,
    opened: f64,
    closing: Option<f64>,
}

const OPEN_SECS: f64 = 0.3;
const CLOSE_SECS: f64 = 0.2;

impl Dialog {
    pub fn new(kind: DialogKind, title: String, summary: String, lines: Vec<DiffLine>, now: f64) -> Dialog {
        Dialog {
            kind,
            title,
            summary,
            lines,
            confirm: "Continue".into(),
            danger: false,
            restore_point: true,
            restore_point_available: true,
            blocked: None,
            opened: now,
            closing: None,
        }
    }

    pub fn close(&mut self, now: f64) {
        if self.closing.is_none() {
            self.closing = Some(now);
        }
    }
}

impl ToolApp {
    pub fn draw_dialog(&mut self, ctx: &egui::Context, now: f64) {
        let reduced = self.reduced();
        let pal = self.look.pal.clone();
        let dry_run = self.settings.dry_run;
        let Some(d) = self.dialog.as_mut() else { return };
        let t_open = anim::ease_out_back(anim::progress(now, d.opened, OPEN_SECS, reduced));
        let fade_in = anim::progress(now, d.opened, OPEN_SECS * 0.7, reduced);
        let t_close = d.closing.map_or(0.0, |c| anim::ease_in_cubic(anim::progress(now, c, CLOSE_SECS, reduced)));
        if d.closing.is_some() && t_close >= 1.0 {
            self.dialog = None;
            return;
        }
        if t_open < 1.0 || d.closing.is_some() {
            ctx.request_repaint();
        }
        let a = fade_in * (1.0 - t_close);
        let screen = ctx.content_rect();

        // Dim the page and catch clicks outside.
        let mut dismiss = false;
        egui::Area::new(Id::unique("dialog-scrim")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha((if pal.dark { 150.0 } else { 90.0 } * a) as u8));
            dismiss = resp.clicked();
        });

        let w = (screen.width() - 120.0).clamp(420.0, 680.0);
        let scale = 0.94 + 0.06 * t_open - 0.03 * t_close;
        let mut confirm = false;
        let mut cancel = false;
        egui::Area::new(Id::unique("dialog"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 12.0 * (1.0 - t_open)))
            .show(ctx, |ui| {
                ui.set_opacity(a);
                let frame = egui::Frame::new()
                    .fill(mix(pal.background, pal.surface, 0.75))
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(corner(18.0))
                    .shadow(egui::Shadow { offset: [0, 18], blur: 48, spread: 0, color: pal.shadow })
                    .inner_margin(egui::Margin::same(26));
                frame.show(ui, |ui| {
                    ui.set_width(w * scale);
                    ui.label(egui::RichText::new(&d.title).font(semibold(20.0)).color(pal.text));
                    ui.add_space(4.0);
                    para(ui, &d.summary, 13.5, pal.muted);
                    if dry_run {
                        ui.add_space(8.0);
                        para(ui, "Dry run is on: this only shows what would happen. Nothing will change.", 12.5, pal.accent);
                    }
                    ui.add_space(14.0);

                    // The exact diff.
                    let changes = d.lines.iter().filter(|l| !l.unchanged).count();
                    ui.label(egui::RichText::new(format!("{} OF {} WILL CHANGE", changes, d.lines.len())).font(semibold(11.0)).color(pal.faint));
                    ui.add_space(6.0);
                    egui::Frame::new().fill(pal.text.gamma_multiply(0.035)).corner_radius(corner(10.0)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                            for l in &d.lines {
                                diff_row(ui, &pal, l);
                            }
                        });
                    });

                    if let Some(why) = &d.blocked {
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            glyph(ui.painter(), Glyph::Warn, r.center(), 13.0, AMBER);
                            para(ui, why, 12.5, AMBER);
                        });
                    } else if d.restore_point_available {
                        ui.add_space(12.0);
                        checkbox(ui, &pal, &mut d.restore_point, "Create a restore point first", reduced);
                    }

                    ui.add_space(18.0);
                    ui.allocate_ui_with_layout(vec2(ui.available_width(), 36.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if dry_run { format!("{} (dry run)", d.confirm) } else { d.confirm.clone() };
                        let kind = if d.danger { Kind::Danger } else { Kind::Primary };
                        if button(ui, &pal, &label, kind, d.blocked.is_none() && d.closing.is_none()).clicked() {
                            confirm = true;
                        }
                        ui.add_space(8.0);
                        if button(ui, &pal, "Cancel", Kind::Secondary, true).clicked() {
                            cancel = true;
                        }
                    });
                });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if confirm {
            self.confirm_dialog(now);
        } else if cancel || dismiss {
            if let Some(d) = self.dialog.as_mut() {
                d.close(now);
            }
        }
    }
}

/// One "setting: before → after" line.
fn diff_row(ui: &mut egui::Ui, pal: &motion_ui::style::Palette, l: &DiffLine) {
    let width = ui.available_width();
    let title = super::one_line(ui, &l.target, semibold(12.5), if l.unchanged { pal.faint } else { pal.text }, width - 20.0);
    let from = super::one_line(ui, &l.before, egui::FontId::monospace(11.5), pal.muted, (width - 60.0) / 2.0);
    let to = super::one_line(ui, &l.after, egui::FontId::monospace(11.5), if l.unchanged { pal.faint } else { pal.accent }, (width - 60.0) / 2.0);
    let note = l.note.as_ref().map(|n| super::one_line(ui, n, regular(11.5), AMBER, width - 20.0));
    let h = 44.0 + if note.is_some() { 16.0 } else { 0.0 };
    let (r, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let p = ui.painter();
    let dot = if l.unchanged { pal.faint } else { pal.accent };
    p.circle_filled(pos2(r.left() + 6.0, r.top() + 12.0), 3.0, dot);
    p.galley(pos2(r.left() + 18.0, r.top() + 4.0), title, pal.text);
    let y = r.top() + 24.0;
    let fw = from.size().x;
    p.galley(pos2(r.left() + 18.0, y), from, pal.muted);
    p.text(pos2(r.left() + 26.0 + fw, y + 7.0), Align2::LEFT_CENTER, "→", regular(12.0), pal.faint);
    p.galley(pos2(r.left() + 44.0 + fw, y), to, pal.accent);
    if let Some(n) = note {
        p.galley(pos2(r.left() + 18.0, y + 17.0), n, AMBER);
    }
    if l.unchanged {
        p.text(pos2(r.right() - 4.0, r.top() + 12.0), Align2::RIGHT_CENTER, "no change", regular(11.0), pal.faint);
    } else if l.needs_admin {
        p.text(pos2(r.right() - 4.0, r.top() + 12.0), Align2::RIGHT_CENTER, "admin", regular(11.0), pal.faint);
    }
    p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, pal.border.gamma_multiply(0.5)));
}
