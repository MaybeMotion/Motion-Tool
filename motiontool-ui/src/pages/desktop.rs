//! Desktop: tidies the icons on the Windows desktop. Pick an order (A–Z,
//! colour, type, date, size or your own), watch the preview glide into place,
//! then apply. Only positions in the desktop view change: no file is moved,
//! renamed or deleted. Every arrangement is one History entry, so Undo puts
//! every icon (and "Auto arrange icons") back.

use std::collections::HashMap;

use eframe::egui::{self, pos2, vec2, Align2, Color32, ColorImage, Id, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui};
use motion_ui::anim::Follow;
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::desktop::store::Layouts;
use motiontool_core::desktop::{self, Cell, Colour, Corner, Desktop, Fill, Mode, Options, Plan, Snapshot, RECYCLE_BIN};
use motiontool_core::history::{Action, DiffLine};
use motiontool_core::shellicon::Rgba;
use motiontool_core::system::Knob;
use motiontool_core::{format, task, Error};

use crate::app::{Job, JobKind, JobResult, ToolApp};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, banner, button, button_icon, card, corner, para, section, skeleton, Glyph, Kind, AMBER};

/// What one read of the desktop brings back (made off the UI thread).
pub struct Read {
    pub desk: Desktop,
    pub images: HashMap<String, Rgba>,
    pub colours: HashMap<String, Colour>,
    /// "Show desktop icons" (None: couldn't tell).
    pub icons_shown: Option<bool>,
    /// The Recycle Bin in Windows' desktop icon settings.
    pub recycle_shown: Option<bool>,
}

#[derive(Default)]
pub struct DesktopView {
    pub data: Option<Read>,
    pub error: Option<String>,
    textures: HashMap<String, Option<TextureHandle>>,
    /// Where each icon is drawn in the preview, in cells (gliding to its target).
    glide: HashMap<String, (Follow, Follow)>,
    /// Preview the desktop as it is now instead of the arrangement.
    show_now: bool,
    /// The icon being dragged (Custom order).
    drag: Option<String>,
    pub layout_name: String,
    list_open: bool,
    /// `route_since` of the visit the desktop was last read for.
    read_for: f64,
    /// Said in a toast once the change has been applied.
    note: Option<String>,
    plan: Option<(Options, Plan)>,
    /// Bumped on every read, so the plan is worked out again.
    generation: u64,
    plan_gen: u64,
}

const ICON_PX: u32 = 48;

impl ToolApp {
    pub fn start_desktop_read(&mut self) {
        if self.busy(JobKind::DesktopRead) {
            return;
        }
        #[cfg(feature = "testhook")]
        if let Some(read) = crate::testhook::fake_desktop() {
            self.desktop_read(read, 0.0);
            return;
        }
        let task = task::spawn("desktop", self.waker(), |r| {
            r.progress(None, "Reading the desktop…");
            use motiontool_core::desktop::Shell;
            let desk = desktop::win::WinShell.read()?;
            let n = desk.items.len();
            r.progress(Some(0.0), format!("Reading {} icons…", n));
            let (images, colours) = desktop::win::look(&desk.items, ICON_PX, true, &|done, total| {
                if done % 4 == 0 || done == total {
                    r.progress(Some(done as f32 / total.max(1) as f32), format!("Reading icons ({done} of {total})…"));
                }
            });
            let icons_shown = desktop::win::icons_shown().ok().map(|v| v != "hidden");
            let recycle_shown = desktop::win::recycle_bin_shown().ok().map(|v| v != "hidden");
            Ok(JobResult::DesktopRead(Box::new(Read { desk, images, colours, icons_shown, recycle_shown })))
        });
        self.jobs.push(Job { kind: JobKind::DesktopRead, task });
    }

    pub fn desktop_read(&mut self, r: Read, _now: f64) {
        let v = &mut self.desktop;
        v.error = None;
        v.textures.clear();
        v.glide.retain(|k, _| r.desk.find(k).is_some());
        v.data = Some(r);
        v.generation += 1;
    }

    pub fn desktop_failed(&mut self, e: Error, _now: f64) {
        self.desktop.error = Some(match e {
            Error::Win(m) => m,
            e => e.to_string(),
        });
    }

    /// After an apply or undo: read the desktop again and say what happened.
    pub fn after_desktop_change(&mut self, dry_run: bool, now: f64) {
        if let Some(n) = self.desktop.note.take() {
            if !dry_run {
                self.toasts.push(ToastKind::Info, &n, now);
            }
        }
        if self.desktop.data.is_some() && !dry_run {
            self.start_desktop_read();
        }
    }

    fn desktop_options(&mut self, f: impl FnOnce(&mut Options)) {
        f(&mut self.settings.desktop);
        self.settings_changed();
    }

    fn ask_arrange(&mut self, now: f64) {
        let Some(read) = &self.desktop.data else { return };
        let Some((opts, plan)) = &self.desktop.plan else { return };
        let mut lines = Vec::new();
        if read.desk.flags.auto_arrange {
            lines.push(DiffLine { target: "Auto arrange icons".into(), before: "On".into(), after: "Off (or Windows piles them back on the left)".into(), unchanged: false, note: None, needs_admin: false });
        }
        for m in &plan.moves {
            lines.push(DiffLine { target: m.name.clone(), before: m.from_cell.map(cell_text).unwrap_or_else(|| "Other monitor".into()), after: cell_text(m.to_cell), unchanged: false, note: None, needs_admin: false });
        }
        let title = format!("Arrange desktop by {}{}", opts.mode.label(), if opts.reverse { " (reversed)" } else { "" });
        let mut summary = format!(
            "{} move{}. Only their places on the desktop change: no file or shortcut is moved, renamed or deleted. Undo from History puts every icon back.",
            format::count(plan.moves.len(), "icon", "icons"),
            if plan.moves.len() == 1 { "s" } else { "" }
        );
        if plan.left_elsewhere > 0 {
            summary.push_str(&format!(" {} on your other screen stay where they are.", format::count(plan.left_elsewhere, "icon", "icons")));
        }
        if !plan.overflow.is_empty() {
            summary.push_str(&format!(" {} don't fit and stay where they are.", format::count(plan.overflow.len(), "icon", "icons")));
        }
        let mut d = Dialog::new(DialogKind::Settings { title: title.clone(), source: "desktop".into(), actions: vec![Action::DesktopLayout { snapshot: plan.target.to_json() }] }, format!("{title}?"), summary, lines.clone(), now);
        d.confirm = "Arrange".into();
        d.restore_point_available = false;
        d.restore_point = false;
        if lines.is_empty() {
            d.blocked = Some("The icons are already in this order.".into());
        }
        self.desktop.note = None;
        self.dialog = Some(d);
    }

    fn ask_restore(&mut self, name: &str, now: f64) {
        let Some(read) = &self.desktop.data else { return };
        let layouts = match Layouts::load() {
            Ok(l) => l,
            Err(e) => return self.toasts.push(ToastKind::Error, &e.to_string(), now),
        };
        let Some(saved) = layouts.get(name).cloned() else { return };
        let r = desktop::restore_plan(&read.desk, &saved.snapshot, self.settings.desktop.recycle_top_right);
        let g = &read.desk.grid;
        let lines: Vec<DiffLine> = r
            .moves
            .iter()
            .filter_map(|(p, to)| {
                let it = read.desk.find(p)?;
                let (from, to) = (g.cell_of(it.pos), g.cell_of(*to));
                (from != to).then(|| DiffLine {
                    target: it.name.clone(),
                    before: from.map(cell_text).unwrap_or_else(|| "Other monitor".into()),
                    after: to.map(cell_text).unwrap_or_else(|| "Other monitor".into()),
                    unchanged: false,
                    note: None,
                    needs_admin: false,
                })
            })
            .collect();
        let mut extra = Vec::new();
        if r.missing > 0 {
            extra.push(format!("{} in the layout {} no longer on the desktop and {} skipped", format::count(r.missing, "icon", "icons"), if r.missing == 1 { "is" } else { "are" }, if r.missing == 1 { "is" } else { "are" }));
        }
        if r.added > 0 {
            extra.push(format!("{} new since {} into the next free cells", format::count(r.added, "icon", "icons"), if r.added == 1 { "goes" } else { "go" }));
        }
        let title = format!("Restore desktop layout \"{}\"", saved.name);
        let summary = format!("Puts the icons back where they were on {}.{}", saved.saved, if extra.is_empty() { String::new() } else { format!(" {}.", capital(&extra.join("; "))) });
        let mut d = Dialog::new(DialogKind::Settings { title: title.clone(), source: "desktop".into(), actions: vec![Action::DesktopLayout { snapshot: saved.snapshot.to_json() }] }, format!("{title}?"), summary, lines, now);
        d.confirm = "Restore".into();
        d.restore_point_available = false;
        d.restore_point = false;
        self.desktop.note = Some(match (r.missing, r.added) {
            (0, 0) => format!("Restored \"{}\"", saved.name),
            (m, 0) => format!("Restored \"{}\": {} skipped (no longer on the desktop)", saved.name, format::count(m, "icon", "icons")),
            (0, a) => format!("Restored \"{}\": {} placed in free cells", saved.name, format::count(a, "new icon", "new icons")),
            (m, a) => format!("Restored \"{}\": {} skipped, {} placed in free cells", saved.name, format::count(m, "icon", "icons"), format::count(a, "new icon", "new icons")),
        });
        self.dialog = Some(d);
    }

    fn save_layout(&mut self, now: f64) {
        let name = self.desktop.layout_name.trim().to_string();
        let Some(read) = &self.desktop.data else { return };
        if name.is_empty() {
            return;
        }
        let snap = Snapshot::of(&read.desk);
        let res = Layouts::load().and_then(|mut l| {
            let replaced = l.get(&name).is_some();
            l.put(&name, snap);
            l.save().map(|_| replaced)
        });
        match res {
            Ok(replaced) => {
                self.toasts.push(ToastKind::Success, &format!("{} layout \"{name}\"", if replaced { "Updated" } else { "Saved" }), now);
                self.desktop.layout_name.clear();
            }
            Err(e) => self.toasts.push(ToastKind::Error, &format!("Couldn't save the layout: {e}"), now),
        }
    }

    fn delete_layout(&mut self, name: &str, now: f64) {
        match Layouts::load().and_then(|mut l| {
            l.remove(name);
            l.save()
        }) {
            Ok(()) => self.toasts.push(ToastKind::Info, &format!("Removed layout \"{name}\""), now),
            Err(e) => self.toasts.push(ToastKind::Error, &e.to_string(), now),
        }
    }

    /// Recomputes the plan when the options or the desktop changed.
    fn desktop_plan(&mut self) {
        let Some(read) = &self.desktop.data else { return };
        let opts = self.settings.desktop.clone();
        let fresh = matches!(&self.desktop.plan, Some((o, _)) if *o == opts) && self.desktop.plan_gen == self.desktop.generation;
        if !fresh {
            let p = desktop::plan(&read.desk, &opts, &read.colours);
            self.desktop.plan = Some((opts, p));
            self.desktop.plan_gen = self.desktop.generation;
        }
    }
}

fn cell_text(c: Cell) -> String {
    format!("Column {}, row {}", c.col + 1, c.row + 1)
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    ui::page_title(ui, &pal, "Desktop", "Tidy your desktop icons: pick an order, watch the preview, then arrange. Files never move, and History can put every icon back.");

    // Read again on every visit (no watchers, no polling).
    if app.desktop.read_for != app.route_since {
        app.desktop.read_for = app.route_since;
        app.start_desktop_read();
    }
    let reading = app.jobs.iter().find(|j| j.kind == JobKind::DesktopRead).map(|j| (j.task.fraction, j.task.label.clone()));

    if let Some(err) = app.desktop.error.clone() {
        if app.desktop.data.is_none() || reading.is_none() {
            if banner(ui, &pal, Glyph::Warn, AMBER, "Can't reach the desktop right now", &format!("{err}. If Explorer is restarting, give it a moment; with another shell, arranging isn't available."), Some(if reading.is_some() { "Trying…" } else { "Retry" })) && reading.is_none() {
                app.desktop.error = None;
                app.start_desktop_read();
            }
            ui.add_space(12.0);
            if app.desktop.data.is_none() {
                return;
            }
        }
    }
    if app.desktop.data.is_none() {
        loading(ui, &pal, now, reduced, reading.as_ref().map(|r| r.1.as_str()).unwrap_or("Reading the desktop…"));
        return;
    }
    app.desktop_plan();

    controls(app, ui, &pal, reduced);
    ui.add_space(14.0);
    preview(app, ui, &pal, now, reduced, reading.as_ref());
    ui.add_space(12.0);
    actions(app, ui, &pal, now, reading.is_some());
    ui.add_space(6.0);
    changes(app, ui, &pal, reduced);
    layouts(app, ui, &pal, now);
    options(app, ui, &pal, now, reduced);
}

fn loading(ui: &mut Ui, pal: &Palette, now: f64, reduced: bool, label: &str) {
    card(ui, pal, |ui| {
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, (w * 0.42).min(380.0)), Sense::hover());
        let p = ui.painter();
        skeleton(p, r, pal, now, reduced);
        p.text(r.center(), Align2::CENTER_CENTER, label, regular(13.0), pal.muted);
    });
    if !reduced {
        ui.ctx().request_repaint();
    }
}

// ---------------------------------------------------------------- sort controls

fn controls(app: &mut ToolApp, ui: &mut Ui, pal: &Palette, reduced: bool) {
    let opts = app.settings.desktop.clone();
    let labels: Vec<String> = Mode::ALL.iter().map(|m| m.label().to_string()).collect();
    let current = Mode::ALL.iter().position(|m| *m == opts.mode).unwrap_or(0);
    if let Some(i) = crate::pages::optimise::segmented(ui, pal, "desktop-sort", &labels, current, 720.0, reduced) {
        app.desktop.show_now = false;
        app.desktop_options(|o| o.mode = Mode::ALL[i]);
    }
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let dir = match opts.mode {
            Mode::Alphabetical => Some(["A to Z", "Z to A"]),
            Mode::Colour => Some(["Rainbow", "Reversed"]),
            Mode::Type => Some(["A to Z inside groups", "Z to A inside groups"]),
            Mode::Date => Some(["Newest first", "Oldest first"]),
            Mode::Size => Some(["Biggest first", "Smallest first"]),
            Mode::Custom => None,
        };
        if let Some(d) = dir {
            if chip(ui, pal, d[usize::from(opts.reverse)], Some(Glyph::Chevron), true) {
                app.desktop.show_now = false;
                app.desktop_options(|o| o.reverse = !o.reverse);
            }
        }
        let fill = if opts.fill == Fill::Columns { "Down the columns" } else { "Across the rows" };
        if chip(ui, pal, fill, None, true) {
            app.desktop.show_now = false;
            app.desktop_options(|o| o.fill = if o.fill == Fill::Columns { Fill::Rows } else { Fill::Columns });
        }
        let start = if opts.corner == Corner::TopLeft { "From the top left" } else { "From the top right" };
        if chip(ui, pal, start, None, true) {
            app.desktop.show_now = false;
            app.desktop_options(|o| o.corner = if o.corner == Corner::TopLeft { Corner::TopRight } else { Corner::TopLeft });
        }
        let gaps_ok = matches!(opts.mode, Mode::Alphabetical | Mode::Colour | Mode::Type);
        let gap_label = match opts.mode {
            Mode::Alphabetical => "Gap between letters",
            Mode::Colour => "Gap between colours",
            _ => "Gap between groups",
        };
        if gaps_ok && toggle_chip(ui, pal, gap_label, opts.gaps) {
            app.desktop.show_now = false;
            app.desktop_options(|o| o.gaps = !o.gaps);
        }
        if !opts.pinned.is_empty() && chip(ui, pal, &format!("Unpin all ({})", opts.pinned.len()), Some(Glyph::Pin), true) {
            app.desktop_options(|o| o.pinned.clear());
        }
    });
    if opts.mode == Mode::Custom {
        ui.add_space(6.0);
        para(ui, "Drag icons in the preview to put them in your own order. It's remembered for next time.", 12.5, pal.muted);
    }
}

/// A small rounded button that reads like a setting.
fn chip(ui: &mut Ui, pal: &Palette, text: &str, icon: Option<Glyph>, enabled: bool) -> bool {
    let font = regular(12.5);
    let w = ui::text_width(ui, text, font.clone()) + 26.0 + if icon.is_some() { 18.0 } else { 0.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered() && enabled, 0.14);
    let p = ui.painter();
    p.rect(r, corner(15.0), mix(pal.text.gamma_multiply(0.04), pal.accent, 0.06 + 0.08 * hover), Stroke::new(1.0, mix(pal.border, pal.accent, 0.2 + 0.3 * hover)), StrokeKind::Inside);
    let mut x = r.left() + 13.0;
    if let Some(g) = icon {
        ui::glyph(p, g, pos2(x + 6.0, r.center().y), 12.0, pal.muted);
        x += 18.0;
    }
    p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, text, font, if enabled { pal.text } else { pal.faint });
    resp.clicked() && enabled
}

fn toggle_chip(ui: &mut Ui, pal: &Palette, text: &str, on: bool) -> bool {
    let font = regular(12.5);
    let w = ui::text_width(ui, text, font.clone()) + 52.0;
    let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = ui.ctx().animate_bool_with_time(resp.id.with("on"), on, 0.2);
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("h"), resp.hovered(), 0.14);
    let p = ui.painter();
    p.rect(r, corner(15.0), mix(pal.text.gamma_multiply(0.04), pal.accent, 0.06 + 0.1 * t + 0.05 * hover), Stroke::new(1.0, mix(pal.border, pal.accent, 0.2 + 0.45 * t)), StrokeKind::Inside);
    let track = Rect::from_center_size(pos2(r.left() + 22.0, r.center().y), vec2(22.0, 13.0));
    p.rect_filled(track, corner(6.5), mix(pal.text.gamma_multiply(0.18), pal.accent, t));
    p.circle_filled(pos2(track.left() + 6.5 + 9.0 * t, track.center().y), 4.6, Color32::WHITE);
    p.text(pos2(r.left() + 40.0, r.center().y), Align2::LEFT_CENTER, text, font, pal.text);
    resp.clicked()
}

// ---------------------------------------------------------------- preview

fn preview(app: &mut ToolApp, ui: &mut Ui, pal: &Palette, now: f64, reduced: bool, reading: Option<&(Option<f32>, String)>) {
    let ctx = ui.ctx().clone();
    // Taken out while drawing (the closures below need `app`), put back at the end.
    let Some(read) = app.desktop.data.take() else { return };
    let Some((opts, plan)) = app.desktop.plan.clone() else {
        app.desktop.data = Some(read);
        return;
    };
    let g = read.desk.grid;
    let (cols, rows) = (g.cols(), g.rows());
    let moving = plan.moves.len();

    card(ui, pal, |ui| {
        // Header: title, counts, Now / Arranged.
        let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        let p = ui.painter();
        p.text(pos2(hr.left(), hr.center().y - 6.0), Align2::LEFT_CENTER, "Preview", semibold(15.0), pal.text);
        let sub = match reading {
            Some((f, label)) => format!("{label}{}", f.map(|f| format!(" {:.0}%", f * 100.0)).unwrap_or_default()),
            None if app.desktop.show_now => format!("Your desktop now: {} on the main screen", format::count(read.desk.items.len() - read.desk.elsewhere().len(), "icon", "icons")),
            None if moving == 0 => "Already in this order".to_string(),
            None => format!("{} would move", format::count(moving, "icon", "icons")),
        };
        p.text(pos2(hr.left(), hr.center().y + 9.0), Align2::LEFT_CENTER, sub, regular(12.0), pal.muted);
        let labels = ["Now".to_string(), "Arranged".to_string()];
        let seg = Rect::from_min_size(pos2(hr.right() - 190.0, hr.top()), vec2(190.0, 30.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(seg));
        if let Some(i) = crate::pages::optimise::segmented(&mut child, pal, "desktop-now", &labels, usize::from(!app.desktop.show_now), 190.0, reduced) {
            app.desktop.show_now = i == 0;
        }
        ui.add_space(10.0);

        // The canvas: the primary monitor's work area, scaled down.
        let w = ui.available_width();
        let ratio = (rows as f32 * g.spacing.y as f32) / (cols as f32 * g.spacing.x as f32).max(1.0);
        let h = (w * ratio).min(400.0);
        let w2 = (h / ratio).min(w);
        let (outer, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let canvas = Rect::from_center_size(outer.center(), vec2(w2, h));
        let p = ui.painter().clone();
        p.rect(canvas.expand(6.0), corner(12.0), mix(ui::card_fill(pal), pal.accent, if pal.dark { 0.05 } else { 0.03 }), Stroke::new(1.0, pal.border), StrokeKind::Inside);
        let cw = canvas.width() / cols as f32;
        let ch = canvas.height() / rows as f32;
        let cell_rect = |x: f32, y: f32| Rect::from_min_size(pos2(canvas.left() + x * cw, canvas.top() + y * ch), vec2(cw, ch));
        // Faint dots on the grid.
        for c in 0..cols {
            for r in 0..rows {
                p.circle_filled(cell_rect(c as f32, r as f32).center(), 1.0, pal.text.gamma_multiply(0.09));
            }
        }

        let targets: Vec<(String, f32, f32)> = if app.desktop.show_now {
            read.desk.items.iter().filter_map(|i| g.cell_of(i.pos).map(|c| (i.parsing.clone(), c.col as f32, c.row as f32))).collect()
        } else {
            let mut t: Vec<(String, f32, f32)> = plan.cells.iter().map(|(p, c)| (p.clone(), c.col as f32, c.row as f32)).collect();
            // Icons that don't fit keep their place.
            t.extend(plan.overflow.iter().filter_map(|p| read.desk.find(p).and_then(|i| g.cell_of(i.pos)).map(|c| (p.clone(), c.col as f32, c.row as f32))));
            t
        };

        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        let mut moving_now = false;
        let pinned: Vec<String> = opts.pinned.iter().map(|s| s.to_ascii_lowercase()).collect();
        let icon = (cw.min(ch) * 0.64).clamp(10.0, 48.0);
        let label_px = (cw * 0.14).clamp(0.0, 11.0);
        let pointer = ctx.pointer_hover_pos();
        let mut toggle_pin: Option<String> = None;
        let mut drop: Option<(String, Cell)> = None;
        let mut hovered: Option<(Rect, String)> = None;

        for (parsing, tx, ty) in &targets {
            let Some(item) = read.desk.find(parsing) else { continue };
            let (fx, fy) = app.desktop.glide.entry(parsing.clone()).or_default();
            moving_now |= fx.update(tx * 100.0, dt, reduced);
            moving_now |= fy.update(ty * 100.0, dt, reduced);
            let (x, y) = (fx.value / 100.0, fy.value / 100.0);
            let mut r = cell_rect(x, y);
            let id = Id::unique(("desk-icon", parsing.as_str()));
            let resp = ui.interact(r, id, if opts.mode == Mode::Custom && !app.desktop.show_now && !item.is_recycle_bin() { Sense::click_and_drag() } else { Sense::click() });
            if resp.secondary_clicked() && !(opts.recycle_top_right && item.is_recycle_bin()) {
                toggle_pin = Some(parsing.clone());
            }
            if resp.drag_started() {
                app.desktop.drag = Some(parsing.clone());
            }
            let dragging = app.desktop.drag.as_deref() == Some(parsing.as_str());
            if dragging {
                if let Some(ptr) = pointer {
                    r = Rect::from_center_size(ptr, r.size());
                }
                if resp.drag_stopped() {
                    if let Some(ptr) = ctx.pointer_interact_pos() {
                        let col = (((ptr.x - canvas.left()) / cw).floor().max(0.0) as usize).min(cols - 1);
                        let row = (((ptr.y - canvas.top()) / ch).floor().max(0.0) as usize).min(rows - 1);
                        drop = Some((parsing.clone(), Cell { col, row }));
                    }
                }
            }
            let hover = ctx.animate_bool_with_time(id.with("h"), resp.hovered() || dragging, 0.14);
            if hover > 0.01 {
                p.rect_filled(r.shrink(1.5), corner(6.0), pal.accent.gamma_multiply(0.14 * hover));
            }
            let is_pinned = pinned.contains(&parsing.to_ascii_lowercase());
            let ic = Rect::from_center_size(pos2(r.center().x, r.top() + 4.0 + icon / 2.0 + if label_px >= 7.0 { 0.0 } else { (ch - icon) / 2.0 - 4.0 }), vec2(icon, icon));
            match texture(&ctx, &mut app.desktop.textures, &read.images, parsing) {
                Some(t) => {
                    p.image(t.id(), ic, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                }
                None => {
                    let c = read.colours.get(parsing).map(|c| {
                        let [r, g, b] = c.rgb();
                        Color32::from_rgb(r, g, b)
                    });
                    p.rect_filled(ic.shrink(icon * 0.1), corner(icon * 0.18), c.unwrap_or(pal.faint));
                }
            }
            if label_px >= 7.0 {
                let gal = ui::one_line(ui, &item.name, regular(label_px), pal.text.gamma_multiply(0.85), cw - 4.0);
                p.galley(pos2(r.center().x - gal.size().x / 2.0, ic.bottom() + 2.0), gal, pal.text);
            }
            if is_pinned {
                let at = pos2(r.right() - 7.0, r.top() + 7.0);
                p.circle_filled(at, 6.5, pal.accent);
                ui::glyph(&p, Glyph::Pin, at, 8.0, Color32::WHITE);
            }
            if resp.hovered() && !dragging {
                hovered = Some((r, parsing.clone()));
            }
        }
        if moving_now {
            ctx.request_repaint();
        }

        // Hover card with the full name.
        if let Some((r, parsing)) = hovered {
            if let Some(item) = read.desk.find(&parsing) {
                let mut lines = vec![item.kind.label().to_string()];
                if let Some(s) = item.size.filter(|_| item.kind == desktop::Kind::File) {
                    lines.push(format::bytes(s));
                }
                if opts.recycle_top_right && item.is_recycle_bin() {
                    lines.push("Always top right (Settings)".into());
                } else {
                    lines.push(if pinned.contains(&parsing.to_ascii_lowercase()) { "Right-click to unpin".into() } else { "Right-click to pin it here".into() });
                }
                if opts.mode == Mode::Custom && !app.desktop.show_now && !item.is_recycle_bin() {
                    lines.push("Drag to reorder".into());
                }
                tip(ui, pal, r, &item.name, &lines.join(" · "), canvas);
            }
        }

        if let Some(pin) = toggle_pin {
            app.desktop_options(|o| {
                let low = pin.to_ascii_lowercase();
                if o.pinned.iter().any(|x| x.to_ascii_lowercase() == low) {
                    o.pinned.retain(|x| x.to_ascii_lowercase() != low);
                } else {
                    o.pinned.push(pin);
                }
            });
        }
        if let Some((what, cell)) = drop {
            reorder(app, &read.desk, &plan, &what, cell);
        }
        if !ctx.input(|i| i.pointer.any_down()) {
            app.desktop.drag = None;
        }

        // Icons on other monitors.
        let elsewhere = read.desk.elsewhere().len();
        if elsewhere > 0 {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("{} on your other screen.", format::count(elsewhere, "icon is", "icons are"))).font(regular(12.5)).color(pal.muted));
                ui.add_space(6.0);
                let bring = app.settings.desktop.bring_others;
                if chip(ui, pal, "Leave them there", if bring { None } else { Some(Glyph::Check) }, true) && bring {
                    app.desktop_options(|o| o.bring_others = false);
                }
                if chip(ui, pal, "Bring them to this screen", if bring { Some(Glyph::Check) } else { None }, true) && !bring {
                    app.desktop.show_now = false;
                    app.desktop_options(|o| o.bring_others = true);
                }
            });
        }
        let _ = now;
    });
    app.desktop.data = Some(read);
}

/// Moves `what` to `cell` in the Custom order (dropping on an icon puts it there, on a gap: in fill order).
fn reorder(app: &mut ToolApp, desk: &Desktop, plan: &Plan, what: &str, cell: Cell) {
    let opts = &app.settings.desktop;
    let pinned: Vec<String> = opts.pinned.iter().map(|s| s.to_ascii_lowercase()).collect();
    let movable = |p: &String| !(pinned.contains(&p.to_ascii_lowercase()) || (opts.recycle_top_right && p.eq_ignore_ascii_case(RECYCLE_BIN)));
    // The sorted icons in the order they were placed.
    let mut order: Vec<String> = plan.cells.iter().map(|(p, _)| p.clone()).filter(|p| movable(p)).collect();
    let fill = desk.grid.order(opts.fill, opts.corner);
    let rank = |c: Cell| fill.iter().position(|x| *x == c).unwrap_or(usize::MAX);
    let at = |p: &String| plan.cells.iter().find(|(q, _)| q == p).map(|(_, c)| rank(*c)).unwrap_or(usize::MAX);
    let Some(from) = order.iter().position(|p| p == what) else { return };
    let item = order.remove(from);
    let target = rank(cell);
    let to = order.iter().position(|p| at(p) >= target).unwrap_or(order.len());
    order.insert(to, item);
    app.desktop_options(|o| o.custom = order);
}

fn tip(ui: &Ui, pal: &Palette, over: Rect, title: &str, text: &str, bounds: Rect) {
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("desk-tip")));
    let tg = ui::one_line(ui, title, semibold(12.5), pal.text, 320.0);
    let sg = ui::one_line(ui, text, regular(11.5), pal.muted, 320.0);
    let w = tg.size().x.max(sg.size().x) + 22.0;
    let mut r = Rect::from_min_size(pos2(over.center().x - w / 2.0, over.bottom() + 6.0), vec2(w, 44.0));
    if r.bottom() > bounds.bottom() + 40.0 {
        r = r.translate(vec2(0.0, -(r.height() + over.height() + 12.0)));
    }
    let dx = (bounds.left() - r.left()).max(0.0) + (bounds.right() - r.right()).min(0.0);
    let r = r.translate(vec2(dx, 0.0));
    ui::glow(&p, r, 8.0, Color32::from_black_alpha(60), 10.0);
    p.rect(r, corner(8.0), ui::card_fill(pal), Stroke::new(1.0, pal.border), StrokeKind::Inside);
    p.galley(pos2(r.left() + 11.0, r.top() + 6.0), tg, pal.text);
    p.galley(pos2(r.left() + 11.0, r.top() + 24.0), sg, pal.muted);
}

fn texture(ctx: &egui::Context, cache: &mut HashMap<String, Option<TextureHandle>>, images: &HashMap<String, Rgba>, id: &str) -> Option<TextureHandle> {
    if let Some(t) = cache.get(id) {
        return t.clone();
    }
    let t = images.get(id).map(|i| ctx.load_texture(format!("desk-icon-{id}"), ColorImage::from_rgba_unmultiplied([i.size, i.size], &i.pixels), TextureOptions::LINEAR));
    cache.insert(id.to_string(), t.clone());
    t
}

// ---------------------------------------------------------------- apply, changes, layouts, options

fn actions(app: &mut ToolApp, ui: &mut Ui, pal: &Palette, now: f64, reading: bool) {
    let moves = app.desktop.plan.as_ref().map(|(_, p)| p.moves.len()).unwrap_or(0);
    let applying = app.busy(JobKind::Apply);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let label = if app.settings.dry_run { "Rehearse arrangement" } else { "Arrange desktop" };
        if button_icon(ui, pal, Some(Glyph::Desktop), label, Kind::Primary, moves > 0 && !applying && !reading).clicked() {
            app.ask_arrange(now);
        }
        if button_icon(ui, pal, Some(Glyph::Restore), "Refresh", Kind::Secondary, !reading).clicked() {
            app.start_desktop_read();
        }
        let note = if app.settings.dry_run { "Dry run is on: you'll see the full list, and nothing moves." } else { "Turns off \"Auto arrange icons\" so Windows keeps your order." };
        ui.add_space(4.0);
        ui.label(egui::RichText::new(note).font(regular(12.0)).color(pal.faint));
    });
}

fn changes(app: &mut ToolApp, ui: &mut Ui, pal: &Palette, reduced: bool) {
    let Some((_, plan)) = app.desktop.plan.as_ref() else { return };
    if plan.moves.is_empty() {
        return;
    }
    let n = plan.moves.len();
    let open = app.desktop.list_open;
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = ui.ctx().animate_bool_with_time(Id::unique("desk-list-open"), open, if reduced { 0.0 } else { 0.2 });
    let p = ui.painter();
    let c = pos2(r.left() + 8.0, r.center().y);
    let rot = egui::emath::Rot2::from_angle(std::f32::consts::FRAC_PI_2 * t);
    let pts: Vec<Pos2> = [(-2.0, -4.0), (2.5, 0.0), (-2.0, 4.0)].iter().map(|(x, y)| c + rot * vec2(*x, *y)).collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.6, pal.muted)));
    p.text(pos2(r.left() + 22.0, r.center().y), Align2::LEFT_CENTER, format!("What moves ({n})"), semibold(13.0), pal.text);
    if resp.clicked() {
        app.desktop.list_open = !open;
    }
    if t > 0.01 {
        let Some((_, plan)) = app.desktop.plan.as_ref() else { return };
        card(ui, pal, |ui| {
            for m in plan.moves.iter().take(300) {
                ui.horizontal(|ui| {
                    let w = ui.available_width();
                    ui.add_sized(vec2(w * 0.42, 20.0), egui::Label::new(egui::RichText::new(&m.name).font(regular(12.5)).color(pal.text.gamma_multiply(t))).truncate());
                    let from = m.from_cell.map(cell_text).unwrap_or_else(|| "Other screen".into());
                    ui.label(egui::RichText::new(format!("{from}  →  {}", cell_text(m.to_cell))).font(regular(12.5)).color(pal.muted.gamma_multiply(t)));
                });
            }
        });
    }
    ui.add_space(6.0);
}

fn layouts(app: &mut ToolApp, ui: &mut Ui, pal: &Palette, now: f64) {
    section(ui, pal, "Saved layouts");
    let list = Layouts::load().map(|l| l.list).unwrap_or_default();
    let mut restore = None;
    let mut remove = None;
    let mut save = false;
    card(ui, pal, |ui| {
        para(ui, "Save where every icon is now, and put them back later. Icons added since go into free cells; ones that are gone are skipped.", 12.5, pal.muted);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 140.0).min(380.0);
            egui::Frame::new().fill(pal.text.gamma_multiply(0.05)).stroke(Stroke::new(1.0, pal.border)).corner_radius(corner(8.0)).inner_margin(egui::Margin::symmetric(10, 7)).show(ui, |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut app.desktop.layout_name).hint_text("Name, e.g. Work or Gaming").frame(egui::Frame::NONE).desired_width(w).font(regular(13.0)));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    save = true;
                }
            });
            if button(ui, pal, "Save layout", Kind::Secondary, !app.desktop.layout_name.trim().is_empty()).clicked() {
                save = true;
            }
        });
        if !list.is_empty() {
            ui.add_space(10.0);
        }
        for l in &list {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&l.name).font(semibold(13.0)).color(pal.text));
                ui.label(egui::RichText::new(format!("{} · saved {}", format::count(l.snapshot.items.len(), "icon", "icons"), l.saved)).font(regular(12.0)).color(pal.muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(ui, pal, "Remove", Kind::Ghost, true).clicked() {
                        remove = Some(l.name.clone());
                    }
                    if button(ui, pal, "Restore", Kind::Secondary, !app.busy(JobKind::Apply)).clicked() {
                        restore = Some(l.name.clone());
                    }
                });
            });
        }
    });
    if save {
        app.save_layout(now);
    }
    if let Some(n) = restore {
        app.ask_restore(&n, now);
    }
    if let Some(n) = remove {
        app.delete_layout(&n, now);
    }
}

fn options(app: &mut ToolApp, ui: &mut Ui, pal: &Palette, now: f64, reduced: bool) {
    section(ui, pal, "Desktop options");
    let (icons_shown, recycle_shown) = app.desktop.data.as_ref().map(|r| (r.icons_shown, r.recycle_shown)).unwrap_or((None, None));
    if recycle_shown == Some(false) {
        if banner(ui, pal, Glyph::Info, pal.accent, "The Recycle Bin is hidden", "It's turned off in Windows' desktop icon settings. Show it again (recorded in History, so it can be undone).", Some("Show Recycle Bin")) {
            app.ask_settings("Show the Recycle Bin on the desktop", "desktop", vec![Action::Setting { knob: Knob::RecycleBinIcon, value: "shown".into() }], "Turns the Recycle Bin back on in Windows' desktop icon settings.", now);
        }
        ui.add_space(8.0);
    }
    card(ui, pal, |ui| {
        let row = |ui: &mut Ui, title: &str, text: &str, on: bool, id: &str| -> bool {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::hover());
            let p = ui.painter();
            p.text(pos2(r.left(), r.center().y - 9.0), Align2::LEFT_CENTER, title, semibold(13.5), pal.text);
            p.text(pos2(r.left(), r.center().y + 10.0), Align2::LEFT_CENTER, text, regular(12.0), pal.muted);
            let sw = Rect::from_center_size(pos2(r.right() - 24.0, r.center().y), vec2(40.0, 22.0));
            crate::pages::startup::switch(ui, pal, sw, Id::unique(id), on, reduced)
        };
        if row(ui, "Recycle Bin always top right", "After every arrangement and restore, on the main screen. Never part of the sort.", app.settings.desktop.recycle_top_right, "desk-rb") {
            app.desktop_options(|o| o.recycle_top_right = !o.recycle_top_right);
        }
        if let Some(shown) = icons_shown {
            if row(ui, "Show desktop icons", "Hide every icon for a clean desktop (recorded in History).", shown, "desk-icons") {
                let (title, value) = if shown { ("Hide desktop icons", "hidden") } else { ("Show desktop icons", "shown") };
                app.ask_settings(title, "desktop", vec![Action::Setting { knob: Knob::DesktopIcons, value: value.into() }], "Like right-clicking the desktop › View › Show desktop icons. Nothing is deleted.", now);
            }
        }
    });
}

#[cfg(feature = "testhook")]
impl ToolApp {
    /// The testhook's way in: the arrange dialog (it never confirms it).
    pub fn test_ask_arrange(&mut self, now: f64) {
        self.desktop_plan();
        self.ask_arrange(now);
    }
}
