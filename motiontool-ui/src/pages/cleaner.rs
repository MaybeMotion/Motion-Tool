//! Drive Cleaner: every item measured first and shown with its size, grouped
//! (Windows, browsers, shader caches, apps, developer caches, advanced). Tick
//! what to clean, see the exact list in the confirm dialog, then a summary of
//! what was freed. Cookies and history are separate opt-ins.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use eframe::egui::{self, pos2, vec2, Align2, Id, Rect, Sense, Stroke, Ui};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::cleaner::{self, Cleaned, Found, Group, How, Places, Rule, StoreAnalysis};
use motiontool_core::history::DiffLine;
use motiontool_core::safety::Guard;
use motiontool_core::{format, procs, task};
use rayon::prelude::*;

use crate::app::{Job, JobKind, JobResult, ToolApp};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, checkbox_at, corner, one_line, page_title, para, pill, pill_icon, risk_color, section, skeleton, Glyph, Kind, AMBER};

#[derive(Default)]
pub struct CleanerView {
    pub rules: Vec<Rule>,
    pub found: HashMap<String, Found>,
    /// Programs running when last measured (lower-case exe names).
    pub running: HashSet<String>,
    pub selected: HashSet<String>,
    pub expanded: HashSet<String>,
    pub scanned: bool,
    /// The last clean: results and whether it was a dry run.
    pub last: Option<(Vec<Cleaned>, bool)>,
    pub dism: Option<StoreAnalysis>,
}

impl CleanerView {
    fn rule(&self, id: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }
    fn bytes(&self, id: &str) -> u64 {
        self.found.get(id).map_or(0, |f| f.bytes)
    }
    /// Can be ticked right now.
    fn selectable(&self, r: &Rule, elevated: bool) -> bool {
        (!r.needs_admin || elevated) && self.found.get(&r.id).is_some_and(|f| f.unknown || f.bytes > 0 || f.files > 0)
    }
    pub fn selected_bytes(&self) -> u64 {
        self.selected.iter().map(|id| self.bytes(id)).sum()
    }
}

impl ToolApp {
    pub fn start_clean_scan(&mut self) {
        if self.busy(JobKind::CleanScan) {
            return;
        }
        let task = task::spawn("cleaner scan", self.waker(), move |r| {
            r.progress(None, "Finding what can be cleaned…");
            let rules = cleaner::rules(&Places::system());
            let guard = Guard::system();
            let cancel = r.cancel_flag();
            let stop = || cancel.load(Ordering::Relaxed);
            let done = std::sync::atomic::AtomicUsize::new(0);
            let n = rules.len().max(1);
            let found: HashMap<String, Found> = rules
                .par_iter()
                .map(|rule| {
                    let f = cleaner::scan(rule, &guard, &stop);
                    let i = done.fetch_add(1, Ordering::Relaxed) + 1;
                    r.progress(Some(i as f32 / n as f32), format!("Measuring {}…", rule.name));
                    (rule.id.clone(), f)
                })
                .collect();
            r.check()?;
            Ok(JobResult::CleanScanned { rules, found, running: procs::running() })
        });
        self.jobs.push(Job { kind: JobKind::CleanScan, task });
    }

    pub fn start_dism_analyse(&mut self) {
        let task = task::spawn("dism analyse", self.waker(), |r| {
            r.progress(None, "DISM is analysing the component store (a minute or two)…");
            Ok(JobResult::DismAnalysed(cleaner::analyse_component_store()?))
        });
        self.jobs.push(Job { kind: JobKind::DismAnalyse, task });
    }

    /// The confirm dialog: every ticked item with its size, and why any will be skipped.
    pub fn ask_clean(&mut self, now: f64) {
        let v = &self.cleaner;
        let running = procs::running();
        let mut lines = Vec::new();
        let mut ids = Vec::new();
        let mut total = 0;
        for r in v.rules.iter().filter(|r| v.selected.contains(&r.id)) {
            let f = v.found.get(&r.id);
            let skip = if r.needs_admin && !self.elevated { Some("Needs admin: skipped".to_string()) } else { r.blocked_by(&running).map(|app| format!("Close {app} first: skipped")) };
            let size = match f {
                Some(f) if f.unknown => "size unknown".to_string(),
                Some(f) => format!("{}{}", format::bytes(f.bytes), if f.files > 1 { format!(", {}", format::count(f.files as usize, "file", "files")) } else { String::new() }),
                None => "-".into(),
            };
            let after = match r.how {
                How::RecycleBin => "emptied",
                How::ComponentStore => "cleaned up by DISM",
                _ => "deleted",
            };
            if skip.is_none() {
                total += f.map_or(0, |f| f.bytes);
                ids.push(r.id.clone());
            }
            lines.push(DiffLine { target: r.name.clone(), before: size, after: after.into(), unchanged: skip.is_some(), note: skip.or_else(|| r.private_data.then(|| r.description.clone())), needs_admin: r.needs_admin });
        }
        if lines.is_empty() {
            return;
        }
        let mut d = Dialog::new(
            DialogKind::Clean(ids.clone()),
            format!("Clean {}?", format::count(ids.len(), "item", "items")),
            format!("Deletes about {} of caches and temporary files. Windows and your apps rebuild what they need; files in use are skipped. This can't be undone.", format::bytes(total)),
            lines,
            now,
        );
        d.confirm = "Clean".into();
        d.restore_point = false;
        d.restore_point_available = false;
        if ids.is_empty() {
            d.blocked = Some("Nothing can be cleaned right now: see the notes above.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_clean(&mut self, ids: Vec<String>) {
        let dry = self.settings.dry_run;
        let elevated = self.elevated;
        let work: Vec<(Rule, Found)> = ids.iter().filter_map(|id| Some((self.cleaner.rule(id)?.clone(), self.cleaner.found.get(id)?.clone()))).collect();
        let task = task::spawn("clean", self.waker(), move |r| {
            let guard = Guard::system();
            let running = procs::running();
            let cancel = r.cancel_flag();
            let stop = || cancel.load(Ordering::Relaxed);
            let n = work.len().max(1);
            let mut out = Vec::new();
            for (i, (rule, found)) in work.iter().enumerate() {
                if stop() {
                    break;
                }
                let base = i as f32 / n as f32;
                r.progress(Some(base), format!("Cleaning {}…", rule.name));
                let name = rule.name.clone();
                out.push(cleaner::clean(rule, found, &guard, elevated, &running, dry, &stop, &mut |p| r.progress(Some(base), format!("{name}: {p}"))));
            }
            Ok(JobResult::Cleaned { results: out, dry_run: dry })
        });
        self.jobs.push(Job { kind: JobKind::Clean, task });
    }

    pub fn cleaner_finished(&mut self, r: JobResult, now: f64) {
        match r {
            JobResult::CleanScanned { rules, found, running } => {
                let first = !self.cleaner.scanned;
                let v = &mut self.cleaner;
                v.rules = rules;
                v.found = found;
                v.running = running;
                v.scanned = true;
                if first {
                    let elevated = self.elevated;
                    let picks: Vec<String> = v.rules.iter().filter(|r| r.recommended && v.selectable(r, elevated)).map(|r| r.id.clone()).collect();
                    v.selected = picks.into_iter().collect();
                } else {
                    let keep: HashSet<String> = v.rules.iter().filter(|r| v.selectable(r, self.elevated)).map(|r| r.id.clone()).collect();
                    v.selected.retain(|id| keep.contains(id));
                }
                if let (Some(a), Some(f)) = (&v.dism, v.found.get_mut("component-store")) {
                    f.unknown = false;
                    f.bytes = a.reclaimable;
                }
            }
            JobResult::DismAnalysed(a) => {
                self.toasts.push(ToastKind::Success, &format!("Component store: about {} could be cleaned up{}", format::bytes(a.reclaimable), if a.recommended { " (Windows recommends it)" } else { "" }), now);
                if let Some(f) = self.cleaner.found.get_mut("component-store") {
                    f.unknown = false;
                    f.bytes = a.reclaimable;
                    f.info = None;
                }
                self.cleaner.dism = Some(a);
            }
            JobResult::Cleaned { results, dry_run } => {
                let bytes: u64 = results.iter().map(|c| c.bytes).sum();
                let text = if dry_run { format!("Dry run: would free {}", format::bytes(bytes)) } else { format!("Freed {}", format::bytes(bytes)) };
                self.toasts.push(ToastKind::Success, &text, now);
                self.cleaner.last = Some((results, dry_run));
                if !dry_run {
                    self.cleaner.dism = None;
                    self.start_clean_scan();
                    if self.space.drives.is_some() {
                        self.load_drives();
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    page_title(ui, &pal, "Cleaner", "Temporary files and caches Windows and your apps rebuild. Every item shows its size before anything is cleaned.");
    if !app.cleaner.scanned && !app.busy(JobKind::CleanScan) {
        app.start_clean_scan();
    }
    hero(app, ui, now);
    last_result(app, ui);
    if !app.cleaner.scanned {
        for g in 0..2 {
            section(ui, &pal, if g == 0 { "Windows" } else { "Browsers" });
            for i in 0..3 {
                card(ui, &pal, |ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
                    let p = ui.painter();
                    skeleton(p, Rect::from_min_size(r.min + vec2(32.0, 2.0), vec2(r.width() * (0.32 + 0.06 * i as f32), 14.0)), &pal, now, reduced);
                    skeleton(p, Rect::from_min_size(r.min + vec2(32.0, 24.0), vec2(r.width() * 0.5, 10.0)), &pal, now, reduced);
                    skeleton(p, Rect::from_min_size(pos2(r.right() - 80.0, r.top() + 4.0), vec2(70.0, 16.0)), &pal, now, reduced);
                });
                ui.add_space(8.0);
            }
        }
        if !reduced {
            ui.ctx().request_repaint();
        }
        return;
    }
    let groups: Vec<Group> = Group::ALL.into_iter().filter(|g| app.cleaner.rules.iter().any(|r| r.group == *g)).collect();
    let mut row_i = 0;
    for g in groups {
        let rules: Vec<Rule> = app.cleaner.rules.iter().filter(|r| r.group == g).cloned().collect();
        let total: u64 = rules.iter().map(|r| app.cleaner.bytes(&r.id)).sum();
        section(ui, &pal, &format!("{} · {}", g.label(), format::bytes(total)));
        for r in rules {
            rule_row(app, ui, &pal, &r, now, reduced, row_i);
            row_i += 1;
            ui.add_space(8.0);
        }
    }
}

fn hero(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let scanning = app.jobs.iter().find(|j| j.kind == JobKind::CleanScan).map(|j| (j.task.label.clone(), j.task.fraction));
    let cleaning = app.jobs.iter().find(|j| j.kind == JobKind::Clean).map(|j| (j.task.label.clone(), j.task.fraction));
    let selected = app.cleaner.selected_bytes();
    let found: u64 = app.cleaner.found.values().map(|f| f.bytes).sum();
    let n = app.cleaner.selected.len();
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                let shown = ui.ctx().animate_value_with_time(Id::unique("clean-total"), selected as f32, if reduced { 0.0 } else { 0.5 });
                ui.label(egui::RichText::new(format::bytes(shown.max(0.0) as u64)).font(semibold(30.0)).color(pal.text));
                let sub = if app.cleaner.scanned { format!("selected to free, of {} found", format::bytes(found)) } else { "measuring…".to_string() };
                ui.label(egui::RichText::new(sub).font(regular(13.0)).color(pal.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let busy = scanning.is_some() || cleaning.is_some();
                let label = if n == 0 { "Clean selected".to_string() } else { format!("Clean selected ({n})") };
                if button_icon(ui, &pal, Some(Glyph::Broom), &label, Kind::Primary, n > 0 && !busy).clicked() {
                    app.ask_clean(now);
                }
                if button(ui, &pal, "Rescan", Kind::Secondary, !busy).clicked() {
                    app.start_clean_scan();
                }
                if button(ui, &pal, "Recommended", Kind::Ghost, app.cleaner.scanned && !busy).clicked() {
                    let elevated = app.elevated;
                    let v = &mut app.cleaner;
                    let picks: HashSet<String> = v.rules.iter().filter(|r| r.recommended && v.selectable(r, elevated)).map(|r| r.id.clone()).collect();
                    v.selected = picks;
                }
            });
        });
        if let Some((label, frac)) = cleaning.or(scanning) {
            ui.add_space(12.0);
            progress_bar(ui, &pal, "clean-progress", frac, now, reduced);
            ui.add_space(6.0);
            let g = one_line(ui, &label, regular(12.5), pal.muted, ui.available_width());
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y), Sense::hover());
            ui.painter().galley(r.min, g, pal.muted);
        }
    });
    ui.add_space(4.0);
}

pub fn progress_bar(ui: &mut Ui, pal: &Palette, id: &str, fraction: Option<f32>, now: f64, reduced: bool) {
    let w = ui.available_width();
    let (bar, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(bar, corner(3.0), pal.text.gamma_multiply(0.08));
    match fraction {
        Some(f) => {
            let f = ui.ctx().animate_value_with_time(Id::unique(id), f, 0.3);
            p.rect_filled(Rect::from_min_size(bar.min, vec2(w * f.clamp(0.0, 1.0), 6.0)), corner(3.0), pal.accent);
        }
        None => {
            let t = if reduced { 0.5 } else { (now * 0.6).fract() as f32 };
            let x = bar.left() + (w + 160.0) * anim::ease_in_out_cubic(t) - 160.0;
            let band = Rect::from_min_max(pos2(x.max(bar.left()), bar.top()), pos2((x + 160.0).min(bar.right()), bar.bottom()));
            if band.width() > 0.0 {
                p.rect_filled(band, corner(3.0), pal.accent);
            }
        }
    }
    ui.ctx().request_repaint();
}

fn last_result(app: &mut ToolApp, ui: &mut Ui) {
    let pal = app.look.pal.clone();
    let Some((results, dry)) = app.cleaner.last.clone() else { return };
    let names: HashMap<String, String> = app.cleaner.rules.iter().map(|r| (r.id.clone(), r.name.clone())).collect();
    let bytes: u64 = results.iter().map(|c| c.bytes).sum();
    let files: u64 = results.iter().map(|c| c.files).sum();
    let in_use: usize = results.iter().map(|c| c.failed.len()).sum();
    let skipped: Vec<String> = results.iter().filter_map(|c| c.skipped.as_ref().map(|s| format!("{} ({s})", names.get(&c.id).cloned().unwrap_or_else(|| c.id.clone())))).collect();
    let mut close = false;
    ui.add_space(8.0);
    let title = if dry { format!("Dry run: would free {}", format::bytes(bytes)) } else { format!("Freed {}", format::bytes(bytes)) };
    let mut text = format!("{} removed", format::count(files as usize, "file", "files"));
    if in_use > 0 {
        text.push_str(&format!(" · {} in use were skipped", format::count(in_use, "file", "files")));
    }
    if !skipped.is_empty() {
        text.push_str(&format!(" · not cleaned: {}", skipped.join(", ")));
    }
    if ui::banner(ui, &pal, Glyph::Check, pal.success, &title, &text, Some("Dismiss")) {
        close = true;
    }
    if close {
        app.cleaner.last = None;
    }
    ui.add_space(4.0);
}

#[allow(clippy::too_many_arguments)]
fn rule_row(app: &mut ToolApp, ui: &mut Ui, pal: &Palette, r: &Rule, now: f64, reduced: bool, i: usize) {
    let appear = anim::ease_out_cubic(anim::progress(now, app.route_since + 0.02 * i.min(16) as f64, 0.35, reduced));
    if appear < 1.0 {
        ui.ctx().request_repaint();
    }
    let f = app.cleaner.found.get(&r.id).cloned();
    let selectable = app.cleaner.selectable(r, app.elevated);
    let selected = app.cleaner.selected.contains(&r.id);
    let expanded = app.cleaner.expanded.contains(&r.id);
    let items = f.as_ref().and_then(|f| f.plan.as_ref()).map(|p| p.items.len()).unwrap_or(0);
    let sel_t = ui.ctx().animate_bool_with_time(Id::unique(("cl-sel", &r.id)), selected, if reduced { 0.0 } else { 0.18 });
    let open_t = ui.ctx().animate_bool_with_time(Id::unique(("cl-open", &r.id)), expanded, if reduced { 0.0 } else { 0.25 });
    let blocked = r.blocked_by(&app.cleaner.running).map(str::to_string);
    let mut toggle = false;
    let mut expand = false;
    let mut analyse = false;
    ui.add_space(6.0 * (1.0 - appear));
    egui::Frame::new()
        .fill(mix(ui::card_fill(pal), pal.accent, 0.08 * sel_t).gamma_multiply(appear))
        .stroke(Stroke::new(1.0, mix(pal.border, pal.accent, 0.55 * sel_t)))
        .corner_radius(corner(12.0))
        .inner_margin(egui::Margin { left: 16, right: 16, top: 12, bottom: 12 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let top = ui.cursor().min;
            let width = ui.available_width();
            ui.horizontal(|ui| {
                ui.add_space(32.0);
                ui.vertical(|ui| {
                    ui.set_width(width - 32.0 - 150.0);
                    ui.label(egui::RichText::new(&r.name).font(semibold(14.5)).color(if selectable { pal.text } else { pal.muted }));
                    ui.add_space(2.0);
                    para(ui, &r.description, 12.5, pal.muted);
                    if let Some(n) = &r.note {
                        ui.add_space(3.0);
                        para(ui, n, 12.0, AMBER);
                    }
                    ui.add_space(8.0);
                    let (rr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                    let p = ui.painter();
                    let mut x = rr.left();
                    x += pill(ui, p, pos2(x, rr.center().y), r.risk.label(), risk_color(r.risk, pal), pal) + 6.0;
                    if r.private_data {
                        x += pill(ui, p, pos2(x, rr.center().y), "Opt-in", pal.accent, pal) + 6.0;
                    }
                    if r.needs_admin && !app.elevated {
                        x += pill_icon(ui, p, pos2(x, rr.center().y), Some(Glyph::Shield), "Needs admin", AMBER, pal) + 6.0;
                    }
                    if let Some(b) = &blocked {
                        x += pill_icon(ui, p, pos2(x, rr.center().y), Some(Glyph::Warn), &format!("Close {b} to clean"), AMBER, pal) + 6.0;
                    }
                    if let Some(f) = &f {
                        if f.files > 0 {
                            pill(ui, p, pos2(x, rr.center().y), &format::count(f.files as usize, "file", "files"), pal.muted, pal);
                        }
                    }
                });
            });
            if selectable {
                let cb = Rect::from_center_size(pos2(top.x + 10.0, top.y + 11.0), vec2(18.0, 18.0));
                if checkbox_at(ui, pal, cb, Id::unique(("cl-cb", &r.id)), selected, reduced) {
                    toggle = true;
                }
            }
            // Size on the right.
            let right = top.x + width;
            match &f {
                Some(f) if f.unknown => {
                    if app.elevated && !app.busy(JobKind::DismAnalyse) {
                        let br = Rect::from_min_size(pos2(right - 96.0, top.y - 2.0), vec2(96.0, 28.0));
                        let resp = ui.put(br, |ui: &mut Ui| button(ui, pal, "Analyse", Kind::Secondary, true));
                        analyse = resp.clicked();
                    } else {
                        let text = if app.busy(JobKind::DismAnalyse) { "Analysing…" } else { "Size unknown" };
                        ui.painter().text(pos2(right - 4.0, top.y + 11.0), Align2::RIGHT_CENTER, text, regular(12.5), pal.muted);
                    }
                }
                Some(f) => {
                    let shown = ui.ctx().animate_value_with_time(Id::unique(("cl-size", &r.id)), f.bytes as f32, if reduced { 0.0 } else { 0.5 });
                    let col = if f.bytes == 0 { pal.faint } else { pal.text };
                    let text = if f.bytes == 0 && f.files == 0 { "Nothing to clean".to_string() } else { format::bytes(shown.max(0.0) as u64) };
                    ui.painter().text(pos2(right - if items > 0 { 30.0 } else { 4.0 }, top.y + 11.0), Align2::RIGHT_CENTER, text, if f.bytes == 0 { regular(12.5) } else { semibold(15.0) }, col);
                }
                None => skeleton(ui.painter(), Rect::from_min_size(pos2(right - 90.0, top.y + 2.0), vec2(80.0, 18.0)), pal, now, reduced),
            }
            if items > 0 {
                let chev_r = Rect::from_center_size(pos2(right - 8.0, top.y + 11.0), vec2(22.0, 22.0));
                let cresp = ui.interact(chev_r, Id::unique(("cl-chev", &r.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("What's in it");
                let rot = open_t * std::f32::consts::FRAC_PI_2;
                let pts = [(-2.0f32, -5.0f32), (3.0, 0.0), (-2.0, 5.0)].map(|(x, y)| {
                    let (s, c) = rot.sin_cos();
                    chev_r.center() + vec2(x * c - y * s, x * s + y * c) * 0.8
                });
                ui.painter().add(egui::Shape::line(pts.to_vec(), Stroke::new(1.5, pal.muted)));
                expand = cresp.clicked();
            }
            if open_t > 0.0 {
                if let Some(plan) = f.as_ref().and_then(|f| f.plan.as_ref()) {
                    let mut biggest: Vec<_> = plan.items.iter().collect();
                    biggest.sort_by_key(|i| std::cmp::Reverse(i.bytes));
                    let shown: Vec<_> = biggest.into_iter().take(8).collect();
                    let more = items.saturating_sub(shown.len());
                    let full_h = 10.0 + shown.len() as f32 * 22.0 + if more > 0 { 22.0 } else { 0.0 };
                    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), full_h * open_t), Sense::hover());
                    let clip = ui.painter().with_clip_rect(area);
                    let mut y = area.top() + 8.0;
                    for it in shown {
                        let g = one_line(ui, &it.path.display().to_string(), egui::FontId::monospace(11.5), pal.muted, area.width() - 140.0);
                        clip.galley(pos2(area.left() + 32.0, y), g, pal.muted);
                        clip.text(pos2(area.right() - 30.0, y + 7.0), Align2::RIGHT_CENTER, format::bytes(it.bytes), regular(12.0), pal.muted);
                        y += 22.0;
                    }
                    if more > 0 {
                        clip.text(pos2(area.left() + 32.0, y + 7.0), Align2::LEFT_CENTER, format!("and {more} more"), regular(12.0), pal.faint);
                    }
                    if open_t < 1.0 {
                        ui.ctx().request_repaint();
                    }
                }
            }
        });
    if toggle && !app.cleaner.selected.remove(&r.id) {
        app.cleaner.selected.insert(r.id.clone());
    }
    if expand && !app.cleaner.expanded.remove(&r.id) {
        app.cleaner.expanded.insert(r.id.clone());
    }
    if analyse {
        app.start_dism_analyse();
    }
}
