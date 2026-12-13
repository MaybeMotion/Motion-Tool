//! Optimise: tweaks (Essential / Advanced / Gaming / Preferences, with
//! CTT-style recommended selections), power plans, DNS, Windows Update modes,
//! Windows features and fixes, and the before/after benchmark.
//!
//! Each tweak row shows what it does, its risk, whether it lowers security,
//! how good the evidence is, and whether it's in effect on this PC right now.
//! Applying shows the exact before → after list first; each tweak becomes its
//! own History entry, so any one can be undone later.

use std::collections::{HashMap, HashSet};

use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, Ui};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::history::{Action, DiffLine, Engine};
use motiontool_core::system::WindowsSystem;
use motiontool_core::tweaks::{self, Applies, Catalogue, Group, State, Tweak};
use motiontool_core::{format, restore, task};

use crate::app::{Job as AppJob, JobKind, JobResult, ToolApp};
use crate::pages::optimise_more::{self, MoreState};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, checkbox_at, corner, item_badges, one_line, para, pill, pill_icon, section, skeleton, Glyph, Kind, AMBER};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Tweaks,
    Power,
    Dns,
    Updates,
    Features,
    Benchmark,
}

impl Section {
    pub const ALL: [Section; 6] = [Section::Tweaks, Section::Power, Section::Dns, Section::Updates, Section::Features, Section::Benchmark];
    pub fn label(self) -> &'static str {
        match self {
            Section::Tweaks => "Tweaks",
            Section::Power => "Power",
            Section::Dns => "DNS",
            Section::Updates => "Updates",
            Section::Features => "Features & fixes",
            Section::Benchmark => "Benchmark",
        }
    }
}

pub struct OptimiseView {
    pub catalogue: Catalogue,
    pub section: Section,
    pub group: Group,
    pub selected: HashSet<String>,
    pub states: Option<HashMap<String, State>>,
    /// Tweak ids MotionTool applied that are still active (undoable here).
    pub undoable: HashMap<String, u64>,
    pub expanded: HashSet<String>,
    pub search: String,
    /// What needs doing for applied changes to show.
    pub pending_explorer: bool,
    pub pending_signout: bool,
    pub pending_restart: bool,
    /// The preset last picked (highlighted until the selection changes).
    pub preset: Option<String>,
    pub more: MoreState,
    loaded: bool,
}

impl Default for OptimiseView {
    fn default() -> Self {
        OptimiseView {
            catalogue: Catalogue::builtin(),
            section: Section::Tweaks,
            group: Group::Essential,
            selected: HashSet::new(),
            states: None,
            undoable: HashMap::new(),
            expanded: HashSet::new(),
            search: String::new(),
            pending_explorer: false,
            pending_signout: false,
            pending_restart: false,
            preset: None,
            more: MoreState::default(),
            loaded: false,
        }
    }
}

/// What a finished "apply tweaks" job reports.
pub struct TweakRun {
    pub results: Vec<(String, Result<usize, String>)>,
    pub dry_run: bool,
    pub applies: Vec<Applies>,
}

impl OptimiseView {
    /// Ticks or unticks a tweak; ticking one of a set of alternatives unticks the others.
    pub fn toggle(&mut self, id: &str) {
        if self.selected.remove(id) {
            return;
        }
        for alt in self.catalogue.alternatives(id) {
            self.selected.remove(&alt.id);
        }
        self.selected.insert(id.to_string());
    }
}

impl ToolApp {
    pub fn start_tweak_states(&mut self) {
        if self.busy(JobKind::TweakStates) {
            return;
        }
        let cat = self.optimise.catalogue.clone();
        let task = task::spawn("tweak states", self.waker(), move |_| {
            let sys = WindowsSystem;
            let build = tweaks::windows_build(&sys);
            let states = cat.tweaks.iter().map(|t| (t.id.clone(), tweaks::state(&sys, t, build).unwrap_or(State::NotApplied))).collect();
            let hist = Engine::standard(&sys).load().unwrap_or_default();
            let undoable = cat.tweaks.iter().filter_map(|t| tweaks::entry_for(&hist, &t.id).map(|e| (t.id.clone(), e))).collect();
            Ok(JobResult::TweakStates { states, undoable })
        });
        self.jobs.push(AppJob { kind: JobKind::TweakStates, task });
    }

    /// The confirm dialog with every setting each selected tweak will change.
    pub fn ask_tweaks(&mut self, ids: Vec<String>, now: f64) {
        let chosen: Vec<Tweak> = ids.iter().filter_map(|id| self.optimise.catalogue.get(id)).cloned().collect();
        if chosen.is_empty() {
            return;
        }
        let sys = WindowsSystem;
        let eng = Engine::standard(&sys);
        let mut lines: Vec<DiffLine> = Vec::new();
        for t in &chosen {
            let actions = t.actions_on(&sys);
            match eng.preview(&actions) {
                Ok(diff) => lines.extend(diff.into_iter().zip(&actions).map(|(mut l, a)| {
                    l.target = format!("{}  ·  {}", t.name, short_label(a));
                    l
                })),
                Err(e) => {
                    self.toasts.push(ToastKind::Error, &format!("Couldn't read the current settings for {}: {e}", t.name), now);
                    return;
                }
            }
        }
        lines.sort_by_key(|l| l.unchanged);
        let changes = lines.iter().filter(|l| !l.unchanged).count();
        let needs_admin = lines.iter().any(|l| l.needs_admin && !l.unchanged);
        let security = chosen.iter().filter(|t| t.reduces_security).map(|t| t.name.clone()).collect::<Vec<_>>();
        let title = if chosen.len() == 1 { format!("Apply \"{}\"?", chosen[0].name) } else { format!("Apply {} tweaks?", chosen.len()) };
        let mut summary = format!("Changes {}. Each tweak is recorded in History first, so you can undo any of them later.", format::count(changes, "setting", "settings"));
        if !security.is_empty() {
            summary.push_str(&format!(" Lowers security: {}.", security.join(", ")));
        }
        let mut d = Dialog::new(DialogKind::Tweaks(ids), title, summary, lines, now);
        d.confirm = "Apply".into();
        d.danger = !security.is_empty();
        d.restore_point_available = self.elevated;
        d.restore_point = self.elevated && self.settings.auto_restore_point && needs_admin;
        if changes == 0 {
            d.blocked = Some("Everything here is already set, so there's nothing to change.".into());
        } else if needs_admin && !self.elevated {
            d.blocked = Some("Some of these settings need admin rights. Restart MotionTool as admin.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_tweaks(&mut self, ids: Vec<String>, restore_first: bool, _now: f64) {
        let chosen: Vec<Tweak> = ids.iter().filter_map(|id| self.optimise.catalogue.get(id)).cloned().collect();
        let dry = self.settings.dry_run;
        let task = task::spawn("tweaks", self.waker(), move |r| {
            let mut point = None;
            if restore_first {
                r.progress(None, "Creating a restore point first…");
                if let restore::Outcome::Created { description } = restore::create(&format!("Before {} tweaks", chosen.len()), dry)? {
                    point = Some(description);
                }
            }
            let sys = WindowsSystem;
            let eng = Engine::standard(&sys);
            let refs: Vec<&Tweak> = chosen.iter().collect();
            let n = refs.len();
            let done = tweaks::apply(&eng, &refs, dry, |i, t| r.progress(Some(i as f32 / n as f32), format!("Applying {}…", t.name)));
            if let Some(p) = point {
                if let Some(id) = done.iter().filter_map(|d| d.outcome.as_ref().ok().and_then(|o| o.entry_id)).next() {
                    let _ = eng.set_restore_point(id, &p);
                }
            }
            let applies = chosen.iter().zip(&done).filter(|(_, d)| d.outcome.as_ref().is_ok_and(|o| o.changed > 0)).map(|(t, _)| t.applies).collect();
            let results = done.into_iter().map(|d| (d.name, d.outcome.map(|o| o.changed).map_err(|e| e.to_string()))).collect();
            Ok(JobResult::TweaksApplied(TweakRun { results, dry_run: dry, applies }))
        });
        self.jobs.push(AppJob { kind: JobKind::Tweaks, task });
    }

    pub fn start_restart_explorer(&mut self) {
        let dry = self.settings.dry_run;
        let task = task::spawn("explorer", self.waker(), move |_| {
            if !dry {
                tweaks::restart_explorer()?;
            }
            Ok(JobResult::ExplorerRestarted { dry_run: dry })
        });
        self.jobs.push(AppJob { kind: JobKind::RestartExplorer, task });
    }

    pub fn tweaks_finished(&mut self, result: JobResult, now: f64) {
        match result {
            JobResult::TweakStates { states, undoable } => {
                self.optimise.states = Some(states);
                self.optimise.undoable = undoable;
            }
            JobResult::TweaksApplied(run) => {
                let ok: Vec<&(String, Result<usize, String>)> = run.results.iter().filter(|(_, r)| r.is_ok()).collect();
                let changed: usize = ok.iter().filter_map(|(_, r)| r.as_ref().ok()).sum();
                let failed: Vec<&(String, Result<usize, String>)> = run.results.iter().filter(|(_, r)| r.is_err()).collect();
                let head = if run.dry_run {
                    format!("Dry run: {} would change {}", format::count(run.results.len(), "tweak", "tweaks"), format::count(changed, "setting", "settings"))
                } else {
                    format!("Applied {} ({} changed)", format::count(ok.len(), "tweak", "tweaks"), format::count(changed, "setting", "settings"))
                };
                self.toasts.push(if failed.is_empty() { ToastKind::Success } else { ToastKind::Error }, &head, now);
                for (name, r) in failed.iter().take(3) {
                    if let Err(e) = r {
                        self.toasts.push(ToastKind::Error, &format!("{name}: {e}"), now);
                    }
                }
                if !run.dry_run {
                    let o = &mut self.optimise;
                    o.pending_explorer |= run.applies.contains(&Applies::Explorer);
                    o.pending_signout |= run.applies.contains(&Applies::SignOut);
                    o.pending_restart |= run.applies.contains(&Applies::Restart);
                    o.selected.clear();
                    o.preset = None;
                }
                self.reload_history(now);
                self.start_tweak_states();
                self.refresh_optimise_extras();
            }
            JobResult::ExplorerRestarted { dry_run } => {
                self.optimise.pending_explorer = false;
                self.toasts.push(ToastKind::Success, if dry_run { "Dry run: would restart Explorer" } else { "Explorer restarted" }, now);
            }
            _ => {}
        }
    }

    /// Ticks a preset's tweaks (replacing the selection), like CTT's recommended selections.
    pub fn pick_preset(&mut self, id: &str, now: f64) {
        let Some(p) = self.optimise.catalogue.preset(id).cloned() else { return };
        let states = self.optimise.states.clone().unwrap_or_default();
        let usable: Vec<String> = p.tweaks.iter().filter(|t| states.get(*t) != Some(&State::NotOnThisPc)).cloned().collect();
        let open = usable.iter().filter(|t| !matches!(states.get(*t), Some(State::Applied))).count();
        self.optimise.selected = usable.iter().cloned().collect();
        self.optimise.preset = Some(p.id.clone());
        let text = if open == 0 {
            format!("{}: all {} tweaks are already in effect", p.name, usable.len())
        } else {
            format!("{}: {} ticked, {open} not applied yet. Review them, then Apply selected.", p.name, usable.len())
        };
        self.toasts.push(ToastKind::Info, &text, now);
    }

    /// Ticks every tweak that's already in effect on this PC.
    pub fn select_installed(&mut self, now: f64) {
        let states = self.optimise.states.clone().unwrap_or_default();
        self.optimise.selected = self.optimise.catalogue.tweaks.iter().filter(|t| states.get(&t.id) == Some(&State::Applied)).map(|t| t.id.clone()).collect();
        self.optimise.preset = None;
        let n = self.optimise.selected.len();
        let mine = self.optimise.selected.iter().filter(|id| self.optimise.undoable.contains_key(*id)).count();
        self.toasts.push(ToastKind::Info, &format!("Ticked {} in effect ({mine} applied by MotionTool, which Undo selected can reverse)", format::count(n, "tweak", "tweaks")), now);
    }
}

/// A compact name for the confirm dialog: the last key part and the value
/// (`ContentDeliveryManager › SilentInstalledAppsEnabled`), the service, or
/// the task's name. The full paths are in the expanded rows and History.
fn short_label(a: &Action) -> String {
    match a {
        Action::RegSet { hive, key, name, .. } | Action::RegDelete { hive, key, name } => {
            let last = key.rsplit('\\').next().unwrap_or(key);
            let n = if name.is_empty() { "(Default)" } else { name };
            format!("{}\\…\\{last} › {n}", hive.short())
        }
        Action::ServiceStart { service, .. } => format!("Service {service}"),
        Action::TaskEnabled { path, .. } => format!("Task {}", path.rsplit('\\').next().unwrap_or(path)),
        Action::Setting { knob, .. } => knob.label(),
        Action::DesktopLayout { .. } => "Desktop icon layout".into(),
    }
}

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    if !app.optimise.loaded {
        app.optimise.loaded = true;
        app.start_tweak_states();
    }
    ui::page_title(ui, &pal, "Optimise", "Privacy, performance and Windows behaviour. Everything is previewed first, recorded in History and can be undone.");

    let labels: Vec<String> = Section::ALL.iter().map(|s| s.label().to_string()).collect();
    let cur = Section::ALL.iter().position(|s| *s == app.optimise.section).unwrap_or(0);
    if let Some(i) = segmented(ui, &pal, "opt-section", &labels, cur, 760.0, reduced) {
        app.optimise.section = Section::ALL[i];
        app.route_since = now;
    }
    ui.add_space(14.0);
    pending_banner(app, ui);

    match app.optimise.section {
        Section::Tweaks => {
            preset_bar(app, ui, now);
            group_tabs(app, ui);
            let g = app.optimise.group;
            toolbar(app, ui, now, g);
            list(app, ui, now, reduced, g);
        }
        Section::Power => optimise_more::power(app, ui, now),
        Section::Dns => optimise_more::dns(app, ui, now),
        Section::Updates => optimise_more::updates(app, ui, now),
        Section::Features => {
            optimise_more::features_intro(app, ui);
            toolbar(app, ui, now, Group::Features);
            list(app, ui, now, reduced, Group::Features);
            optimise_more::fixes(app, ui, now);
        }
        Section::Benchmark => optimise_more::benchmark(app, ui, now),
    }
}

/// A row of tabs with a highlight that glides between them. Returns the tab clicked.
pub fn segmented(ui: &mut Ui, pal: &Palette, id: &str, labels: &[String], current: usize, max_w: f32, reduced: bool) -> Option<usize> {
    let n = labels.len().max(1) as f32;
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width().min(max_w), 40.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(bar, corner(11.0), pal.text.gamma_multiply(0.05));
    p.rect_stroke(bar, corner(11.0), Stroke::new(1.0, pal.border), StrokeKind::Inside);
    let w = (bar.width() - 8.0) / n;
    let x = ui.ctx().animate_value_with_time(Id::unique((id, "hl")), current as f32, if reduced { 0.0 } else { 0.25 });
    let hl = Rect::from_min_size(pos2(bar.left() + 4.0 + x * w, bar.top() + 4.0), vec2(w, bar.height() - 8.0));
    ui.painter().rect_filled(hl, corner(8.0), pal.accent);
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let r = Rect::from_min_size(pos2(bar.left() + 4.0 + i as f32 * w, bar.top() + 4.0), vec2(w, bar.height() - 8.0));
        let resp = ui.interact(r, Id::unique((id, i)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        // The label colour follows the highlight as it slides past.
        let t = (1.0 - (x - i as f32).abs()).clamp(0.0, 1.0);
        let col = mix(pal.text, pal.on_accent, t);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, label, semibold(13.0), col);
        if resp.clicked() && i != current {
            clicked = Some(i);
        }
    }
    clicked
}

fn pending_banner(app: &mut ToolApp, ui: &mut Ui) {
    let pal = app.look.pal.clone();
    let o = &app.optimise;
    if o.pending_explorer {
        let busy = app.busy(JobKind::RestartExplorer);
        if ui::banner(ui, &pal, Glyph::Info, pal.accent, "Restart Explorer to see the changes", "The taskbar and File Explorer close and reopen in a couple of seconds. Open File Explorer windows will close.", Some(if busy { "Restarting…" } else { "Restart Explorer" })) && !busy {
            app.start_restart_explorer();
        }
        ui.add_space(12.0);
    } else if o.pending_restart || o.pending_signout {
        let what = if o.pending_restart { "Restart your PC" } else { "Sign out and back in" };
        ui::banner(ui, &pal, Glyph::Info, pal.accent, &format!("{what} to finish"), "Some of the changes you applied take effect after that.", None);
        ui.add_space(12.0);
    }
}

/// CTT-style "Recommended selections": presets, Clear and Select installed.
fn preset_bar(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    section(ui, &pal, "Recommended selections");
    let presets = app.optimise.catalogue.presets.clone();
    let loaded = app.optimise.states.is_some();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for p in &presets {
            let on = app.optimise.preset.as_deref() == Some(&p.id);
            let kind = if on { Kind::Primary } else { Kind::Secondary };
            let icon = if p.id == "max-fps" { Some(Glyph::Rocket) } else { None };
            if button_icon(ui, &pal, icon, &p.name, kind, loaded).on_hover_text(&p.description).clicked() {
                app.pick_preset(&p.id, now);
            }
        }
        if button(ui, &pal, "Clear", Kind::Ghost, !app.optimise.selected.is_empty()).clicked() {
            app.optimise.selected.clear();
            app.optimise.preset = None;
        }
        if button(ui, &pal, "Select installed tweaks", Kind::Ghost, loaded).on_hover_text("Tick every tweak already in effect on this PC, e.g. to undo the ones MotionTool applied").clicked() {
            app.select_installed(now);
        }
    });
    // Where the ticks are, since a preset spans several tabs.
    let sel = &app.optimise.selected;
    if !sel.is_empty() {
        let mut parts = Vec::new();
        for g in Group::ALL {
            let n = app.optimise.catalogue.in_group(g).filter(|t| sel.contains(&t.id)).count();
            if n > 0 {
                parts.push(format!("{} {n}", g.label()));
            }
        }
        let desc = app.optimise.preset.as_deref().and_then(|id| app.optimise.catalogue.preset(id)).map(|p| format!("{}  ", p.description)).unwrap_or_default();
        ui.add_space(4.0);
        para(ui, &format!("{desc}Ticked: {} ({}).", sel.len(), parts.join(" · ")), 12.5, pal.muted);
    }
    ui.add_space(14.0);
}

fn group_tabs(app: &mut ToolApp, ui: &mut Ui) {
    let pal = app.look.pal.clone();
    let labels: Vec<String> = Group::TABS
        .iter()
        .map(|g| {
            let n = app.optimise.catalogue.in_group(*g).count();
            match app.optimise.states.as_ref() {
                Some(s) => format!("{}  {}/{n}", g.label(), app.optimise.catalogue.in_group(*g).filter(|t| s.get(&t.id) == Some(&State::Applied)).count()),
                None => format!("{}  {n}", g.label()),
            }
        })
        .collect();
    let cur = Group::TABS.iter().position(|g| *g == app.optimise.group).unwrap_or(0);
    if let Some(i) = segmented(ui, &pal, "opt-group", &labels, cur, 640.0, app.reduced()) {
        app.optimise.group = Group::TABS[i];
    }
    ui.add_space(8.0);
    para(ui, app.optimise.group.blurb(), 13.0, pal.muted);
    ui.add_space(12.0);
}

/// The group's tweaks matching the search, grouped by category (in the order
/// categories first appear).
fn visible(app: &ToolApp, group: Group) -> Vec<Tweak> {
    let q = app.optimise.search.trim().to_lowercase();
    let mut v: Vec<Tweak> = app.optimise.catalogue.in_group(group).filter(|t| q.is_empty() || q.split_whitespace().all(|w| t.haystack().contains(w))).cloned().collect();
    let mut order: Vec<String> = Vec::new();
    for t in app.optimise.catalogue.in_group(group) {
        if !order.contains(&t.category) {
            order.push(t.category.clone());
        }
    }
    v.sort_by_key(|t| order.iter().position(|c| c == &t.category).unwrap_or(usize::MAX));
    v
}

fn toolbar(app: &mut ToolApp, ui: &mut Ui, now: f64, group: Group) {
    let pal = app.look.pal.clone();
    let busy = app.busy(JobKind::Tweaks) || app.busy(JobKind::Undo);
    let states = app.optimise.states.clone().unwrap_or_default();
    let sel: Vec<String> = app.optimise.catalogue.tweaks.iter().filter(|t| app.optimise.selected.contains(&t.id)).map(|t| t.id.clone()).collect();
    let to_apply: Vec<String> = sel.iter().filter(|id| !matches!(states.get(*id), Some(State::Applied | State::NotOnThisPc))).cloned().collect();
    let to_undo: Vec<u64> = sel.iter().filter_map(|id| app.optimise.undoable.get(id).copied()).collect();
    let open: Vec<String> = visible(app, group).iter().filter(|t| matches!(states.get(&t.id), Some(State::NotApplied | State::Partly(..)))).map(|t| t.id.clone()).collect();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let label = if to_apply.is_empty() { "Apply selected".to_string() } else { format!("Apply selected ({})", to_apply.len()) };
        if button_icon(ui, &pal, Some(Glyph::Bolt), &label, Kind::Primary, !to_apply.is_empty() && !busy).clicked() {
            app.ask_tweaks(to_apply.clone(), now);
        }
        let label = if to_undo.is_empty() { "Undo selected".to_string() } else { format!("Undo selected ({})", to_undo.len()) };
        if button_icon(ui, &pal, Some(Glyph::Undo), &label, Kind::Secondary, !to_undo.is_empty() && !busy).clicked() {
            app.ask_undo(to_undo.clone(), now);
        }
        // Not offered where the tweaks are trade-offs to pick one by one.
        if matches!(group, Group::Essential | Group::Preferences) && button(ui, &pal, "Select all not applied", Kind::Ghost, !open.is_empty()).clicked() {
            app.optimise.selected.extend(open.iter().cloned());
            app.optimise.preset = None;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let w = (ui.available_width() - 12.0).clamp(140.0, 240.0);
            let frame = egui::Frame::new()
                .fill(pal.text.gamma_multiply(0.05))
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(corner(9.0))
                .inner_margin(egui::Margin { left: 30, right: 10, top: 7, bottom: 7 })
                .show(ui, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut app.optimise.search).hint_text("Search tweaks").frame(egui::Frame::NONE).desired_width(w - 40.0).font(regular(13.0)));
                });
            let r = frame.response.rect;
            let c = pos2(r.left() + 16.0, r.center().y);
            ui.painter().circle_stroke(c + vec2(-1.0, -1.0), 4.6, Stroke::new(1.5, pal.muted));
            ui.painter().line_segment([c + vec2(2.4, 2.4), c + vec2(5.5, 5.5)], Stroke::new(1.6, pal.muted));
        });
    });
    ui.add_space(6.0);
}

pub fn state_color(s: State, pal: &Palette) -> Color32 {
    match s {
        State::Applied => pal.success,
        State::NotApplied => pal.muted,
        State::Partly(..) => AMBER,
        State::NotOnThisPc | State::Unknown => pal.faint,
    }
}

fn list(app: &mut ToolApp, ui: &mut Ui, now: f64, reduced: bool, group: Group) {
    let pal = app.look.pal.clone();
    let tweaks = visible(app, group);
    if tweaks.is_empty() {
        card(ui, &pal, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                para(ui, "No tweaks match.", 13.5, pal.muted);
                ui.add_space(8.0);
            });
        });
        return;
    }
    let mut last_cat = String::new();
    let mut toggles = Vec::new();
    let mut expand = Vec::new();
    for (i, t) in tweaks.iter().enumerate() {
        if t.category != last_cat {
            last_cat = t.category.clone();
            section(ui, &pal, &last_cat);
        }
        let appear = anim::ease_out_cubic(anim::progress(now, app.route_since + 0.025 * i.min(14) as f64, 0.35, reduced));
        if appear < 1.0 {
            ui.ctx().request_repaint();
        }
        ui.add_space(6.0 * (1.0 - appear));
        let state = app.optimise.states.as_ref().and_then(|s| s.get(&t.id).copied());
        let selected = app.optimise.selected.contains(&t.id);
        let expanded = app.optimise.expanded.contains(&t.id);
        let selectable = state != Some(State::NotOnThisPc);
        let sel_t = ui.ctx().animate_bool_with_time(Id::unique(("tw-sel", &t.id)), selected, if reduced { 0.0 } else { 0.18 });
        let open_t = ui.ctx().animate_bool_with_time(Id::unique(("tw-open", &t.id)), expanded, if reduced { 0.0 } else { 0.25 });
        egui::Frame::new()
            .fill(mix(ui::card_fill(&pal), pal.accent, 0.08 * sel_t).gamma_multiply(appear))
            .stroke(Stroke::new(1.0, mix(pal.border, pal.accent, 0.55 * sel_t)))
            .corner_radius(corner(12.0))
            .inner_margin(egui::Margin { left: 16, right: 16, top: 12, bottom: 12 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let top = ui.cursor().min;
                let width = ui.available_width();
                // Text column.
                ui.horizontal(|ui| {
                    ui.add_space(32.0);
                    ui.vertical(|ui| {
                        ui.set_width(width - 32.0 - 170.0);
                        let col = if selectable { pal.text } else { pal.muted };
                        ui.label(egui::RichText::new(&t.name).font(semibold(14.5)).color(col));
                        ui.add_space(2.0);
                        para(ui, &t.description, 12.5, pal.muted);
                        if let Some(n) = &t.note {
                            ui.add_space(3.0);
                            para(ui, n, 12.0, if t.reduces_security { pal.danger } else { AMBER });
                        }
                        ui.add_space(8.0);
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                        let p = ui.painter();
                        let mut x = r.left();
                        x += item_badges(ui, p, pos2(x, r.center().y), &pal, t.risk, true, t.reduces_security, t.evidence);
                        if let Some(a) = t.applies.label() {
                            x += pill(ui, p, pos2(x, r.center().y), a, pal.muted, &pal) + 6.0;
                        }
                        if t.choice.is_some() {
                            x += pill(ui, p, pos2(x, r.center().y), "Pick one", pal.muted, &pal) + 6.0;
                        }
                        if t.needs_admin() && !app.elevated {
                            pill_icon(ui, p, pos2(x, r.center().y), Some(Glyph::Shield), "Admin", AMBER, &pal);
                        }
                    });
                });
                // Tick box, state and expand chevron.
                if selectable {
                    let cb = Rect::from_center_size(pos2(top.x + 10.0, top.y + 11.0), vec2(18.0, 18.0));
                    if checkbox_at(ui, &pal, cb, Id::unique(("tw-cb", &t.id)), selected, reduced) {
                        toggles.push(t.id.clone());
                    }
                }
                let right = top.x + width;
                match state {
                    Some(s) => {
                        let text = s.label();
                        let w = ui::text_width(ui, &text, semibold(11.0)) + 16.0;
                        pill(ui, ui.painter(), pos2(right - w - 26.0, top.y + 11.0), &text, state_color(s, &pal), &pal);
                    }
                    None => skeleton(ui.painter(), Rect::from_min_size(pos2(right - 110.0, top.y + 2.0), vec2(80.0, 18.0)), &pal, now, reduced),
                }
                let chev_r = Rect::from_center_size(pos2(right - 8.0, top.y + 11.0), vec2(22.0, 22.0));
                let cresp = ui.interact(chev_r, Id::unique(("tw-chev", &t.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("What it changes");
                let rot = open_t * std::f32::consts::FRAC_PI_2;
                let pts = [(-2.0f32, -5.0f32), (3.0, 0.0), (-2.0, 5.0)].map(|(x, y)| {
                    let (s, c) = rot.sin_cos();
                    chev_r.center() + vec2(x * c - y * s, x * s + y * c) * 0.8
                });
                ui.painter().add(egui::Shape::line(pts.to_vec(), Stroke::new(1.5, pal.muted)));
                if cresp.clicked() {
                    expand.push(t.id.clone());
                }
                if open_t > 0.0 {
                    steps(app, ui, &pal, t, open_t);
                }
            });
        ui.add_space(8.0);
    }
    if !toggles.is_empty() {
        app.optimise.preset = None;
    }
    for id in toggles {
        app.optimise.toggle(&id);
    }
    for id in expand {
        if !app.optimise.expanded.remove(&id) {
            app.optimise.expanded.insert(id);
        }
    }
}

/// The exact settings a tweak changes, with what they are now.
fn steps(app: &ToolApp, ui: &mut Ui, pal: &Palette, t: &Tweak, open_t: f32) {
    let sys = WindowsSystem;
    let lines = Engine::standard(&sys).preview(&t.actions_on(&sys)).unwrap_or_default();
    let full_h = 12.0 + lines.len() as f32 * 38.0 + if app.optimise.undoable.contains_key(&t.id) { 22.0 } else { 0.0 };
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), full_h * open_t), Sense::hover());
    let clip = ui.painter().with_clip_rect(area);
    let mut y = area.top() + 10.0;
    if let Some(e) = app.optimise.undoable.get(&t.id) {
        clip.text(pos2(area.left() + 32.0, y + 6.0), Align2::LEFT_CENTER, format!("Applied by MotionTool (History #{e}): can be undone"), regular(12.0), pal.accent);
        y += 22.0;
    }
    for l in &lines {
        clip.hline(area.left() + 32.0..=area.right(), y - 4.0, Stroke::new(1.0, pal.border.gamma_multiply(0.5)));
        let g = one_line(ui, &l.target, semibold(12.0), if l.unchanged { pal.muted } else { pal.text }, area.width() - 40.0);
        clip.galley(pos2(area.left() + 32.0, y), g, pal.text);
        let line = match &l.note {
            Some(n) => n.clone(),
            None if l.unchanged => format!("{}   (already set)", l.after),
            None => format!("now {}   →   {}", l.before, l.after),
        };
        let g = one_line(ui, &line, egui::FontId::monospace(11.0), pal.muted, area.width() - 40.0);
        clip.galley(pos2(area.left() + 32.0, y + 17.0), g, pal.muted);
        y += 38.0;
    }
    if open_t < 1.0 {
        ui.ctx().request_repaint();
    }
}
