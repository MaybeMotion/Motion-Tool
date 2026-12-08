//! Space Explorer: pick a drive, scan it (MFT as admin, folder walk
//! otherwise), then explore it as a treemap, a folder tree, the largest files,
//! suggestions and duplicates. Anything picked lands in one selection, with a
//! floating bar to open, move, recycle or delete it.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, Ui};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::delete::{self, Mode, Target};
use motiontool_core::history::DiffLine;
use motiontool_core::safety::{Guard, Intent};
use motiontool_core::space::{self, actions, dupes, find, tree, Drive, Id as NodeId, Kind as FileKind, Method, Tree, ROOT};
use motiontool_core::{format, task};

use crate::app::{Job, JobKind, JobResult, ToolApp};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, corner, glyph, one_line, page_title, para, section, Glyph, Kind, AMBER};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tab {
    #[default]
    Treemap,
    Folders,
    Files,
    Suggestions,
    Duplicates,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Treemap, Tab::Folders, Tab::Files, Tab::Suggestions, Tab::Duplicates];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Treemap => "Treemap",
            Tab::Folders => "Folders",
            Tab::Files => "Largest files",
            Tab::Suggestions => "Suggestions",
            Tab::Duplicates => "Duplicates",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SortBy {
    #[default]
    Size,
    Files,
    Modified,
    Name,
}

#[derive(Default)]
pub struct SpaceView {
    pub drives: Option<Vec<Drive>>,
    pub tree: Option<Tree>,
    /// Bumped whenever the tree changes (items removed), so caches refresh.
    pub version: u64,
    pub tab: Tab,
    /// The folder the treemap shows.
    pub focus: NodeId,
    /// Zoom animation: (from rect, to rect, start time) in treemap space.
    pub zoom: Option<(bool, Rect, f64)>,
    pub prev_focus: Option<NodeId>,
    pub treemap: crate::pages::space_views::TreemapCache,
    pub selected: BTreeSet<NodeId>,
    pub expanded: HashSet<NodeId>,
    pub sort: SortBy,
    pub filter: find::Filter,
    pub files: Option<(u64, find::Filter, Vec<NodeId>)>,
    pub suggestions: Option<(u64, Vec<find::Suggestion>)>,
    pub open_suggestion: Option<&'static str>,
    pub dupes: Option<(NodeId, Vec<dupes::Group>)>,
    pub dupe_min_mb: u64,
    pub keep: usize,
    pub keep_folder: String,
    pub folder_input: String,
    pub move_open: bool,
    pub move_dest: String,
    pub bar_since: f64,
    pub bar_shown: bool,
}

/// Colour for a kind of file: soft, mixed toward the page so the map isn't garish.
pub fn kind_color(k: FileKind, pal: &Palette) -> Color32 {
    let c = match k {
        FileKind::Video => Color32::from_rgb(236, 72, 153),
        FileKind::Audio => Color32::from_rgb(168, 85, 247),
        FileKind::Image => Color32::from_rgb(34, 197, 94),
        FileKind::Document => Color32::from_rgb(59, 130, 246),
        FileKind::Archive => Color32::from_rgb(245, 158, 11),
        FileKind::DiskImage => Color32::from_rgb(239, 68, 68),
        FileKind::Installer => Color32::from_rgb(249, 115, 22),
        FileKind::Program => Color32::from_rgb(14, 165, 233),
        FileKind::Game => Color32::from_rgb(99, 102, 241),
        FileKind::AiModel => Color32::from_rgb(20, 184, 166),
        FileKind::Cache => Color32::from_rgb(202, 160, 20),
        FileKind::Code => Color32::from_rgb(132, 204, 22),
        FileKind::Other => Color32::from_rgb(148, 163, 184),
    };
    mix(c, pal.surface, if pal.dark { 0.28 } else { 0.18 })
}

pub fn folder_color(pal: &Palette) -> Color32 {
    mix(pal.surface, pal.text, if pal.dark { 0.16 } else { 0.12 })
}

impl SpaceView {
    /// Selected items without anything already covered by a selected folder.
    pub fn top_selected(&self, t: &Tree) -> Vec<NodeId> {
        self.selected.iter().copied().filter(|&id| !t.node(id).has(tree::GONE) && !t.ancestors(id).iter().rev().skip(1).any(|a| self.selected.contains(a))).collect()
    }

    pub fn toggle(&mut self, id: NodeId) {
        if id == ROOT {
            return;
        }
        if !self.selected.remove(&id) {
            self.selected.insert(id);
        }
    }
}

impl ToolApp {
    pub fn load_drives(&mut self) {
        self.space.drives = Some(space::drives());
    }

    pub fn start_scan(&mut self, root: PathBuf, now: f64) {
        if self.busy(JobKind::SpaceScan) {
            return;
        }
        let task = task::spawn("space scan", self.waker(), move |r| {
            let cancel = r.cancel_flag();
            let t = space::scan(&root, &cancel, &mut |p| {
                let label = if p.current.is_empty() { format!("{}: {} files", p.phase, p.files) } else { format!("{}: {} files · {}", p.phase, p.files, p.current) };
                r.progress(p.fraction, label);
            })?;
            Ok(JobResult::SpaceScanned(Box::new(t)))
        });
        self.jobs.push(Job { kind: JobKind::SpaceScan, task });
        self.space.dupes = None;
        let _ = now;
    }

    pub fn start_dupes(&mut self, under: NodeId) {
        let Some(t) = self.space.tree.clone() else { return };
        let min = self.space.dupe_min_mb.max(1) << 20;
        let task = task::spawn("duplicates", self.waker(), move |r| {
            let cancel = r.cancel_flag();
            let opts = dupes::Options { min_size: min, ..Default::default() };
            let groups = dupes::find(&t, under, &opts, &cancel, &mut |p| r.progress(p.fraction, format!("{}… {}", p.phase, p.current)))?;
            Ok(JobResult::SpaceDupes { under, groups })
        });
        self.jobs.push(Job { kind: JobKind::SpaceDupes, task });
    }

    /// Confirm dialog for recycling or deleting the selection.
    pub fn ask_space_remove(&mut self, permanent: bool, now: f64) {
        let Some(t) = self.space.tree.as_ref() else { return };
        let items = self.space.top_selected(t);
        if items.is_empty() {
            return;
        }
        let guard = Guard::system();
        let mut lines = Vec::new();
        let mut paths = Vec::new();
        let mut bytes = 0;
        for id in items {
            let path = t.path(id);
            let n = t.node(id);
            let blocked = guard.check(&path, Intent::ExplicitFile).err();
            if blocked.is_none() {
                bytes += n.alloc;
                paths.push(path.clone());
            }
            lines.push(DiffLine {
                target: path.display().to_string(),
                before: format!("{}{}", format::bytes(n.alloc), if n.is_dir() { format!(", {}", format::count(n.files as usize, "file", "files")) } else { String::new() }),
                after: if permanent { "deleted for good".into() } else { "Recycle Bin".into() },
                unchanged: blocked.is_some(),
                note: blocked.map(|b| format!("Protected, left alone: {b}")),
                needs_admin: false,
            });
        }
        let n = paths.len();
        let (title, summary, confirm) = if permanent {
            (format!("Delete {} for good?", format::count(n, "item", "items")), format!("Deletes {} permanently. This can't be undone.", format::bytes(bytes)), "Delete permanently")
        } else {
            (
                format!("Move {} to the Recycle Bin?", format::count(n, "item", "items")),
                format!("{} goes to the Recycle Bin, where you can restore it. The space is freed when the bin is emptied.", format::bytes(bytes)),
                "Move to Recycle Bin",
            )
        };
        let mut d = Dialog::new(DialogKind::SpaceRemove { paths, permanent }, title, summary, lines, now);
        d.confirm = confirm.into();
        d.danger = permanent;
        d.restore_point = false;
        d.restore_point_available = false;
        if n == 0 {
            d.blocked = Some("Everything selected is protected: Windows, system and profile folders are never removed here.".into());
        }
        self.dialog = Some(d);
    }

    pub fn ask_space_move(&mut self, now: f64) {
        let Some(t) = self.space.tree.as_ref() else { return };
        let dest = PathBuf::from(self.space.move_dest.trim());
        if self.space.move_dest.trim().is_empty() || dest.is_relative() {
            self.toasts.push(ToastKind::Error, "Pick where to move them: a full path such as E:\\Moved", now);
            return;
        }
        let guard = Guard::system();
        let mut lines = Vec::new();
        let mut paths = Vec::new();
        let mut bytes = 0;
        for id in self.space.top_selected(t) {
            let path = t.path(id);
            let blocked = guard.check(&path, Intent::ExplicitFile).err();
            let to = actions::move_target(&path, &dest).map(|p| p.display().to_string()).unwrap_or_default();
            if blocked.is_none() {
                bytes += t.node(id).alloc;
                paths.push(path.clone());
            }
            lines.push(DiffLine { target: path.display().to_string(), before: format::bytes(t.node(id).alloc), after: to, unchanged: blocked.is_some(), note: blocked.map(|b| format!("Protected, left alone: {b}")), needs_admin: false });
        }
        let n = paths.len();
        let mut d = Dialog::new(
            DialogKind::SpaceMove { paths, dest: dest.clone() },
            format!("Move {} to {}?", format::count(n, "item", "items"), dest.display()),
            format!("Moves {} there. Nothing is overwritten: anything already there with the same name stops that item.", format::bytes(bytes)),
            lines,
            now,
        );
        d.confirm = "Move".into();
        d.restore_point = false;
        d.restore_point_available = false;
        if n == 0 {
            d.blocked = Some("Everything selected is protected.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_space_remove(&mut self, paths: Vec<PathBuf>, permanent: bool) {
        let dry = self.settings.dry_run;
        let task = task::spawn("remove", self.waker(), move |r| {
            let guard = Guard::system();
            let cancel = r.cancel_flag();
            let stop = || cancel.load(Ordering::Relaxed);
            r.progress(None, "Measuring…");
            let targets: Vec<Target> = paths.iter().map(Target::picked).collect();
            let plan = delete::plan(&targets, &guard, if permanent { Mode::Permanent } else { Mode::Recycle }, &stop);
            let report = delete::execute(&plan, &guard, dry, &stop, &mut |i, n, p| r.progress(Some(i as f32 / n.max(1) as f32), format!("{} {}", if permanent { "Deleting" } else { "Recycling" }, p.display())));
            let removed = if dry { Vec::new() } else { plan.items.iter().map(|i| i.path.clone()).filter(|p| std::fs::symlink_metadata(p).is_err()).collect() };
            Ok(JobResult::SpaceRemoved { removed, bytes: report.bytes, items: report.items_done, failed: report.failed.iter().chain(report.blocked.iter()).map(|(p, e)| format!("{}: {e}", p.display())).collect(), permanent, dry_run: dry })
        });
        self.jobs.push(Job { kind: JobKind::SpaceRemove, task });
    }

    pub fn start_space_move(&mut self, paths: Vec<PathBuf>, dest: PathBuf) {
        let dry = self.settings.dry_run;
        let task = task::spawn("move", self.waker(), move |r| {
            let guard = Guard::system();
            let mut moved = Vec::new();
            let mut failed = Vec::new();
            for (i, p) in paths.iter().enumerate() {
                r.check()?;
                r.progress(Some(i as f32 / paths.len().max(1) as f32), format!("Moving {}", p.display()));
                match actions::move_to(p, &dest, &guard, dry) {
                    Ok(_) => moved.push(p.clone()),
                    Err(e) => failed.push(format!("{}: {e}", p.display())),
                }
            }
            Ok(JobResult::SpaceMoved { moved, failed, dest, dry_run: dry })
        });
        self.jobs.push(Job { kind: JobKind::SpaceMove, task });
    }

    pub fn space_finished(&mut self, r: JobResult, now: f64) {
        match r {
            JobResult::SpaceScanned(t) => {
                let s = &mut self.space;
                s.tree = Some(*t);
                s.version += 1;
                s.focus = ROOT;
                s.zoom = None;
                s.selected.clear();
                s.expanded.clear();
                s.expanded.insert(ROOT);
                s.files = None;
                s.suggestions = None;
                s.dupes = None;
                s.move_open = false;
                let t = s.tree.as_ref().unwrap();
                let how = if t.method == Method::Mft { "MFT" } else { "folder walk" };
                self.toasts.push(ToastKind::Success, &format!("Scanned {} files in {:.1} s ({how})", format::thousands(t.node(ROOT).files as u64), t.scan_ms as f64 / 1000.0), now);
            }
            JobResult::SpaceDupes { under, groups } => {
                let wasted: u64 = groups.iter().map(|g| g.wasted()).sum();
                self.toasts.push(ToastKind::Success, &format!("{} groups of duplicates: {} could be freed", groups.len(), format::bytes(wasted)), now);
                self.space.dupes = Some((under, groups));
            }
            JobResult::SpaceRemoved { removed, bytes, items, failed, permanent, dry_run } => {
                self.forget_paths(&removed);
                let what = format!("{} ({})", format::count(items, "item", "items"), format::bytes(bytes));
                let text = match (dry_run, permanent) {
                    (true, true) => format!("Dry run: would delete {what}"),
                    (true, false) => format!("Dry run: would move {what} to the Recycle Bin"),
                    (false, true) => format!("Freed {}: deleted {}", format::bytes(bytes), format::count(items, "item", "items")),
                    (false, false) => format!("Moved {what} to the Recycle Bin; empty it to free the space"),
                };
                self.toasts.push(ToastKind::Success, &text, now);
                if let Some(f) = failed.first() {
                    self.toasts.push(ToastKind::Error, &format!("{} not removed: {f}", format::count(failed.len(), "item", "items")), now);
                }
                self.load_drives();
            }
            JobResult::SpaceMoved { moved, failed, dest, dry_run } => {
                if !dry_run {
                    self.forget_paths(&moved);
                }
                let text = if dry_run { format!("Dry run: would move {} to {}", format::count(moved.len(), "item", "items"), dest.display()) } else { format!("Moved {} to {}", format::count(moved.len(), "item", "items"), dest.display()) };
                self.toasts.push(ToastKind::Success, &text, now);
                if let Some(f) = failed.first() {
                    self.toasts.push(ToastKind::Error, &format!("{} not moved: {f}", format::count(failed.len(), "item", "items")), now);
                }
                self.space.move_open = false;
                self.load_drives();
            }
            _ => {}
        }
    }

    /// Takes removed or moved paths out of the tree and the selection.
    fn forget_paths(&mut self, paths: &[PathBuf]) {
        let s = &mut self.space;
        let Some(t) = s.tree.as_mut() else { return };
        for p in paths {
            if let Some(id) = t.find(p) {
                t.remove(id);
            }
        }
        s.selected.retain(|&id| !t.node(id).has(tree::GONE));
        if t.node(s.focus).has(tree::GONE) {
            s.focus = t.ancestors(s.focus).into_iter().rev().find(|&a| !t.node(a).has(tree::GONE)).unwrap_or(ROOT);
        }
        s.version += 1;
    }

    pub fn set_focus(&mut self, id: NodeId, from: Option<Rect>, now: f64) {
        let s = &mut self.space;
        if s.focus == id {
            return;
        }
        let zoom_in = s.tree.as_ref().is_some_and(|t| t.ancestors(id).contains(&s.focus));
        s.prev_focus = Some(s.focus);
        s.focus = id;
        s.zoom = Some((zoom_in, from.unwrap_or(Rect::NOTHING), now));
    }
}

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    page_title(ui, &pal, "Space Explorer", "What's filling your drives. Scanning only reads; nothing is removed without a preview.");
    if app.space.drives.is_none() {
        app.load_drives();
    }
    drives(app, ui, now);
    if let Some(job) = app.jobs.iter().find(|j| j.kind == JobKind::SpaceScan) {
        let (label, fraction) = (job.task.label.clone(), job.task.fraction);
        scanning(app, ui, &label, fraction, now);
        return;
    }
    if app.space.tree.is_none() {
        ui.add_space(12.0);
        card(ui, &pal, |ui| {
            para(ui, "Pick a drive above to see what's using it. ", 14.0, pal.text);
            ui.add_space(4.0);
            let how = if app.elevated {
                "Running as admin: NTFS drives are read straight from the Master File Table, usually in a few seconds, with exact sizes and hard links counted once."
            } else {
                "Without admin rights every folder is listed one by one: still quick, but folders you can't open are skipped and hard links count more than once. Restart as admin for the fast, exact scan."
            };
            para(ui, how, 12.5, pal.muted);
        });
        return;
    }
    summary(app, ui, now);
    ui.add_space(14.0);
    let labels: Vec<String> = Tab::ALL.iter().map(|t| t.label().to_string()).collect();
    let current = Tab::ALL.iter().position(|t| *t == app.space.tab).unwrap_or(0);
    if let Some(i) = crate::pages::optimise::segmented(ui, &pal, "space-tabs", &labels, current, 760.0, app.reduced()) {
        app.space.tab = Tab::ALL[i];
    }
    ui.add_space(14.0);
    match app.space.tab {
        Tab::Treemap => crate::pages::space_views::treemap(app, ui, now),
        Tab::Folders => crate::pages::space_views::folders(app, ui, now),
        Tab::Files => crate::pages::space_views::files(app, ui, now),
        Tab::Suggestions => crate::pages::space_views::suggestions(app, ui, now),
        Tab::Duplicates => crate::pages::space_views::duplicates(app, ui, now),
    }
    // Room so the floating bar never covers the last row.
    if !app.space.selected.is_empty() {
        ui.add_space(if app.space.move_open { 130.0 } else { 80.0 });
    }
}

fn drives(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let list = app.space.drives.clone().unwrap_or_default();
    let scanning = app.busy(JobKind::SpaceScan);
    let current = app.space.tree.as_ref().map(|t| t.root_path.clone());
    let w = ui.available_width();
    let per_row = ((w + 12.0) / 272.0).floor().max(1.0) as usize;
    let cw = (w - 12.0 * (per_row as f32 - 1.0)) / per_row as f32;
    let mut scan = None;
    for row in list.chunks(per_row) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            for d in row {
                let (r, resp) = ui.allocate_exact_size(vec2(cw, 92.0), Sense::click());
                let on = current.as_ref() == Some(&d.root);
                let hover = ui.ctx().animate_bool_with_time(Id::unique(("drive", d.letter())), resp.hovered() && !scanning, 0.15);
                let sel = ui.ctx().animate_bool_with_time(Id::unique(("drive-on", d.letter())), on, 0.25);
                let p = ui.painter();
                p.rect_filled(r, corner(14.0), mix(ui::card_fill(&pal), pal.accent, 0.06 * hover + 0.08 * sel));
                p.rect_stroke(r, corner(14.0), Stroke::new(1.0, mix(pal.border, pal.accent, 0.6 * sel + 0.3 * hover)), StrokeKind::Inside);
                glyph(p, Glyph::Treemap, pos2(r.left() + 24.0, r.top() + 24.0), 16.0, mix(pal.muted, pal.accent, sel));
                p.text(pos2(r.left() + 42.0, r.top() + 24.0), Align2::LEFT_CENTER, d.title(), semibold(14.0), pal.text);
                let fs = format!("{}{}", d.file_system, if d.removable { " · USB" } else { "" });
                p.text(pos2(r.right() - 16.0, r.top() + 24.0), Align2::RIGHT_CENTER, fs, regular(11.5), pal.faint);
                // Used space bar: amber over 85%, red over 95%.
                let frac = if d.total > 0 { d.used() as f32 / d.total as f32 } else { 0.0 };
                let col = if frac > 0.95 { pal.danger } else if frac > 0.85 { AMBER } else { pal.accent };
                let bar = Rect::from_min_size(pos2(r.left() + 16.0, r.top() + 46.0), vec2(r.width() - 32.0, 8.0));
                p.rect_filled(bar, corner(4.0), pal.text.gamma_multiply(0.08));
                let shown = ui.ctx().animate_value_with_time(Id::unique(("drive-bar", d.letter())), frac, 0.6);
                p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * shown, bar.height())), corner(4.0), col);
                p.text(pos2(r.left() + 16.0, r.top() + 72.0), Align2::LEFT_CENTER, format!("{} free of {}", format::bytes(d.free), format::bytes(d.total)), regular(12.5), pal.muted);
                p.text(pos2(r.right() - 16.0, r.top() + 72.0), Align2::RIGHT_CENTER, if on { "Rescan" } else { "Scan" }, semibold(12.5), mix(pal.muted, pal.accent, hover.max(sel)));
                if resp.clicked() && !scanning {
                    scan = Some(d.root.clone());
                }
                if !scanning {
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            }
        });
        ui.add_space(12.0);
    }
    // Or a folder.
    ui.horizontal(|ui| {
        let edit = egui::TextEdit::singleline(&mut app.space.folder_input).hint_text("Or a folder, e.g. D:\\Games").desired_width((w - 140.0).min(420.0)).margin(vec2(10.0, 8.0));
        let resp = ui.add(edit);
        let go = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ok = !app.space.folder_input.trim().is_empty() && !scanning;
        if (button(ui, &pal, "Scan folder", Kind::Secondary, ok).clicked() || go) && ok {
            let p = PathBuf::from(app.space.folder_input.trim());
            if p.is_dir() {
                scan = Some(p);
            } else {
                app.toasts.push(ToastKind::Error, &format!("{} isn't a folder", p.display()), now);
            }
        }
    });
    if let Some(root) = scan {
        app.start_scan(root, now);
    }
}

fn scanning(app: &mut ToolApp, ui: &mut Ui, label: &str, fraction: Option<f32>, now: f64) {
    let pal = app.look.pal.clone();
    ui.add_space(16.0);
    let reduced = app.reduced();
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            crate::ui::sidebar::spinner(ui.painter(), r.center(), 9.0, pal.accent, now, reduced);
            ui.label(egui::RichText::new("Scanning…").font(semibold(15.0)).color(pal.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, &pal, "Cancel", Kind::Ghost, true).clicked() {
                    if let Some(j) = app.jobs.iter().find(|j| j.kind == JobKind::SpaceScan) {
                        j.task.cancel();
                    }
                }
            });
        });
        ui.add_space(10.0);
        let w = ui.available_width();
        let (bar, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(bar, corner(3.0), pal.text.gamma_multiply(0.08));
        match fraction {
            Some(f) => {
                let f = ui.ctx().animate_value_with_time(Id::unique("scan-frac"), f, 0.3);
                p.rect_filled(Rect::from_min_size(bar.min, vec2(w * f, 6.0)), corner(3.0), pal.accent);
            }
            None => {
                // A soft band gliding along while the total is unknown.
                let t = if reduced { 0.5 } else { (now * 0.6).fract() as f32 };
                let x = bar.left() + (w + 160.0) * anim::ease_in_out_cubic(t) - 160.0;
                let band = Rect::from_min_max(pos2(x.max(bar.left()), bar.top()), pos2((x + 160.0).min(bar.right()), bar.bottom()));
                if band.width() > 0.0 {
                    p.rect_filled(band, corner(3.0), pal.accent);
                }
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(8.0);
        let g = one_line(ui, label, regular(12.5), pal.muted, w);
        let (r, _) = ui.allocate_exact_size(vec2(w, g.size().y), Sense::hover());
        ui.painter().galley(r.min, g, pal.muted);
    });
    ui.add_space(16.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 420.0), Sense::hover());
    crate::ui::skeleton(ui.painter(), r, &pal, now, reduced);
}

fn summary(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let Some(t) = app.space.tree.as_ref() else { return };
    let r = *t.node(ROOT);
    let how = match t.method {
        Method::Mft => "read from the MFT",
        Method::Walk => "folder walk",
    };
    let notes = t.notes.clone();
    let unreadable = t.unreadable;
    let method = t.method;
    let root = t.root_path.clone();
    section(ui, &pal, &format!("{} · {}", root.display(), how));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (big, small) in [
            (format::bytes(r.alloc), "on disk".to_string()),
            (format::thousands(r.files as u64), "files".to_string()),
            (format!("{:.1} s", t.scan_ms as f64 / 1000.0), "to scan".to_string()),
        ] {
            ui.label(egui::RichText::new(big).font(semibold(20.0)).color(pal.text));
            ui.add_space(-14.0);
            ui.label(egui::RichText::new(small).font(regular(13.0)).color(pal.muted));
        }
    });
    for n in &notes {
        ui.add_space(6.0);
        note(ui, &pal, n);
    }
    if unreadable > 0 && method == Method::Walk {
        ui.add_space(6.0);
        note(ui, &pal, &format!("{} folders couldn't be opened without admin rights and aren't counted.", unreadable));
    }
    let _ = now;
}

pub fn note(ui: &mut Ui, pal: &Palette, text: &str) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        glyph(ui.painter(), Glyph::Info, r.center(), 12.0, AMBER);
        para(ui, text, 12.5, pal.muted);
    });
}

/// The floating bar for whatever is selected. Drawn above the page.
pub fn selection_bar(app: &mut ToolApp, ctx: &egui::Context, now: f64, sidebar: f32) {
    let shown = app.route == crate::app::Route::Space && !app.space.selected.is_empty() && app.space.tree.is_some();
    if shown != app.space.bar_shown {
        app.space.bar_shown = shown;
        app.space.bar_since = now;
    }
    let reduced = app.reduced();
    let t = anim::progress(now, app.space.bar_since, 0.3, reduced);
    let a = if shown { anim::ease_out_back(t) } else { 1.0 - anim::ease_in_cubic(t) };
    let fade = if shown { t } else { 1.0 - t };
    let h = if app.space.move_open { 108.0 } else { 60.0 };
    app.toasts.lift = (h + 14.0) * fade.clamp(0.0, 1.0);
    if fade <= 0.0 {
        return;
    }
    if t < 1.0 {
        ctx.request_repaint();
    }
    let pal = app.look.pal.clone();
    let (count, bytes, single) = match app.space.tree.as_ref() {
        Some(tr) => {
            let top = app.space.top_selected(tr);
            (top.len(), top.iter().map(|&i| tr.node(i).alloc).sum::<u64>(), (top.len() == 1).then(|| tr.path(top[0])))
        }
        None => (0, 0, None),
    };
    let screen = ctx.content_rect();
    let w = (screen.width() - sidebar - 80.0).min(760.0);
    let x = screen.center().x + sidebar / 2.0 - w / 2.0;
    let y = screen.bottom() - 20.0 - h + 30.0 * (1.0 - a);
    let busy = app.busy(JobKind::SpaceRemove) || app.busy(JobKind::SpaceMove);
    let allow_permanent = app.settings.allow_permanent_delete;
    let mut act = None;
    egui::Area::new(Id::unique("space-bar")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).show(ctx, |ui| {
        ui.set_opacity(fade.clamp(0.0, 1.0));
        egui::Frame::new()
            .fill(mix(pal.background, pal.surface, 0.92))
            .stroke(Stroke::new(1.0, mix(pal.border, pal.accent, 0.35)))
            .corner_radius(corner(16.0))
            .shadow(egui::Shadow { offset: [0, 10], blur: 30, spread: 0, color: pal.shadow })
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(w - 32.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{} selected", format::count(count, "item", "items"))).font(semibold(14.0)).color(pal.text));
                    ui.label(egui::RichText::new(format::bytes(bytes)).font(regular(13.0)).color(pal.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if allow_permanent && button(ui, &pal, "Delete", Kind::Danger, !busy).on_hover_text("Permanently, skipping the Recycle Bin").clicked() {
                            act = Some(1);
                        }
                        if button_icon(ui, &pal, Some(Glyph::Trash), "Recycle", Kind::Primary, !busy).clicked() {
                            act = Some(0);
                        }
                        if button(ui, &pal, "Move to…", Kind::Secondary, !busy).clicked() {
                            act = Some(2);
                        }
                        if single.is_some() && button_icon(ui, &pal, Some(Glyph::Folder), "Show", Kind::Ghost, true).on_hover_text("Open in File Explorer").clicked() {
                            act = Some(3);
                        }
                        if button(ui, &pal, "Clear", Kind::Ghost, true).clicked() {
                            act = Some(4);
                        }
                    });
                });
                if app.space.move_open {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("To").font(regular(13.0)).color(pal.muted));
                        let others: Vec<Drive> = app.space.drives.clone().unwrap_or_default().into_iter().filter(|d| app.space.tree.as_ref().is_none_or(|t| !t.root_path.starts_with(&d.root))).collect();
                        for d in others.iter().take(4) {
                            let label = format!("{}: ({} free)", d.letter(), format::bytes(d.free));
                            if button(ui, &pal, &label, Kind::Ghost, true).clicked() {
                                app.space.move_dest = format!("{}:\\Moved by MotionTool", d.letter());
                            }
                        }
                        let edit = egui::TextEdit::singleline(&mut app.space.move_dest).hint_text("E:\\Moved").desired_width(ui.available_width() - 90.0).margin(vec2(8.0, 6.0));
                        ui.add(edit);
                        if button(ui, &pal, "Move", Kind::Primary, !busy && !app.space.move_dest.trim().is_empty()).clicked() {
                            act = Some(5);
                        }
                    });
                }
            });
    });
    match act {
        Some(0) => app.ask_space_remove(false, now),
        Some(1) => app.ask_space_remove(true, now),
        Some(2) => {
            app.space.move_open = !app.space.move_open;
            if app.space.move_dest.is_empty() {
                if let Some(d) = app.space.drives.clone().unwrap_or_default().into_iter().find(|d| app.space.tree.as_ref().is_some_and(|t| !t.root_path.starts_with(&d.root))) {
                    app.space.move_dest = format!("{}:\\Moved by MotionTool", d.letter());
                }
            }
        }
        Some(3) => {
            if let Some(p) = single {
                if let Err(e) = actions::open_in_explorer(&p) {
                    app.toasts.push(ToastKind::Error, &e.to_string(), now);
                }
            }
        }
        Some(4) => {
            app.space.selected.clear();
            app.space.move_open = false;
        }
        Some(5) => app.ask_space_move(now),
        _ => {}
    }
}
