//! Apps: the installer catalogue. Tick apps (or a bundle), then Install;
//! installed apps show a tick and updates show a badge. Each app in the queue
//! gets its own progress bar, and a summary card stays when it's done.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, ecolor::Hsva, pos2, vec2, Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, Ui};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::apps::catalogue::{self, AppEntry, Catalogue, Fallback, InstallerKind, Method};
use motiontool_core::apps::engine::{self, Job, Op, Stage, Summary};
use motiontool_core::apps::winget::{self, ShowInfo};
use motiontool_core::apps::Detected;
use motiontool_core::history::DiffLine;
use motiontool_core::{restore, task};

use crate::app::{Job as AppJob, JobKind, JobResult, ToolApp};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, checkbox_at, corner, glyph, one_line, para, pill_icon, section, skeleton, Glyph, Kind, AMBER};

const TILE_H: f32 = 92.0;
const MIN_TILE_W: f32 = 290.0;

/// The queue that's running (or just finished).
pub struct QueueView {
    pub op: Op,
    pub ids: Vec<String>,
    pub names: Vec<String>,
    pub stages: Arc<Mutex<Vec<Stage>>>,
    pub summary: Option<(Summary, bool)>,
}

#[derive(Default)]
pub struct CustomForm {
    pub open: bool,
    pub name: String,
    pub winget: String,
    pub category: String,
    pub description: String,
    pub url: String,
    pub domains: String,
    pub signer: String,
    pub silent_args: String,
    pub direct: bool,
    pub checked: Option<Result<ShowInfo, String>>,
    pub error: Option<String>,
}

pub struct AppsView {
    pub catalogue: Catalogue,
    pub problems: Vec<String>,
    pub selected: HashSet<String>,
    pub search: String,
    pub category: Option<String>,
    pub detected: Option<Detected>,
    pub winget: Option<Option<String>>,
    pub queue: Option<QueueView>,
    pub form: CustomForm,
    pub icons: crate::icons::Icons,
    started_detect: bool,
}

impl Default for AppsView {
    fn default() -> Self {
        let (catalogue, problems) = Catalogue::load();
        AppsView {
            catalogue,
            problems,
            selected: HashSet::new(),
            search: String::new(),
            category: None,
            detected: None,
            winget: None,
            queue: None,
            form: CustomForm { category: "Utilities".into(), ..Default::default() },
            icons: Default::default(),
            started_detect: false,
        }
    }
}

impl AppsView {
    /// Ticks the first bundle (Louis' Essentials) the first time the page opens.
    pub fn preselect_bundle(&mut self) {
        if let Some(b) = self.catalogue.bundles.first() {
            for id in &b.apps {
                if self.catalogue.get(id).is_some_and(|a| a.method() != Method::Unavailable) {
                    self.selected.insert(id.clone());
                }
            }
        }
    }

    fn installed(&self, id: &str) -> bool {
        self.detected.as_ref().is_some_and(|d| d.installed.contains_key(id))
    }

    fn reload_catalogue(&mut self) {
        let (c, p) = Catalogue::load();
        self.catalogue = c;
        self.problems = p;
        let ids: HashSet<String> = self.catalogue.apps.iter().map(|a| a.id.clone()).collect();
        self.selected.retain(|s| ids.contains(s));
    }
}

// ------------------------------------------------------------------ jobs

impl ToolApp {
    pub fn start_detect(&mut self) {
        if self.busy(JobKind::DetectApps) {
            return;
        }
        let cat = self.apps.catalogue.clone();
        let task = task::spawn("detect apps", self.waker(), move |r| {
            r.progress(None, "Checking what's installed…");
            let version = winget::version();
            let detected = motiontool_core::apps::detect::detect(&cat);
            Ok(JobResult::AppsDetected { detected, winget: version })
        });
        self.jobs.push(AppJob { kind: JobKind::DetectApps, task });
    }

    /// Opens the confirm dialog listing exactly what will happen to each app.
    pub fn ask_apps(&mut self, op: Op, ids: Vec<String>, now: f64) {
        let jobs: Vec<Job> = ids.iter().filter_map(|id| self.apps.catalogue.get(id)).map(|a| Job { app: a.clone(), op }).collect();
        if jobs.is_empty() {
            return;
        }
        let det = self.apps.detected.clone().unwrap_or_default();
        let lines: Vec<DiffLine> = jobs
            .iter()
            .map(|j| {
                let a = &j.app;
                let before = match det.installed.get(&a.id) {
                    Some(i) if !i.version.is_empty() => format!("installed {}", i.version),
                    Some(_) => "installed".into(),
                    None => "not installed".into(),
                };
                let skip = engine::plan_line(j);
                let unchanged = skip.contains("skipped") || skip.contains("Uninstaller page") || (op == Op::Install && det.installed.contains_key(&a.id));
                let after = if op == Op::Install && det.installed.contains_key(&a.id) { "already installed: skipped".into() } else { skip };
                let note = match (&a.note, a.method()) {
                    (_, Method::Direct(f)) if f.silent_args.trim().is_empty() && f.kind == InstallerKind::Exe => Some("Its installer opens a window: finish it there.".to_string()),
                    (Some(n), _) if op == Op::Install => Some(n.clone()),
                    _ => None,
                };
                DiffLine { target: a.name.clone(), before, after, note, unchanged, needs_admin: false }
            })
            .collect();
        let mut lines = lines;
        lines.sort_by_key(|l| l.unchanged); // what will change first
        let n = lines.iter().filter(|l| !l.unchanged).count();
        let (title, confirm) = match op {
            Op::Install => (format!("Install {}?", count(n, "app")), "Install"),
            Op::Upgrade => (format!("Update {}?", count(n, "app")), "Update"),
            Op::Uninstall => (format!("Uninstall {}?", count(n, "app")), "Uninstall"),
        };
        let mut summary = match op {
            Op::Install => "winget installs from each publisher's own manifest (hash checked). Apps not on winget download from the vendor's site and must pass a signature or hash check before they run.".to_string(),
            Op::Upgrade => "Updates through winget to the latest version.".to_string(),
            Op::Uninstall => "Runs each app's own uninstaller through winget. Your files in Documents etc. aren't touched, but app settings may be removed.".to_string(),
        };
        if !self.elevated && op != Op::Uninstall {
            summary.push_str(" Without admin, Windows may ask for permission for some installers.");
        }
        let mut d = Dialog::new(DialogKind::Apps { op, ids }, title, summary, lines, now);
        d.confirm = confirm.into();
        d.danger = op == Op::Uninstall;
        d.restore_point_available = op == Op::Uninstall && self.elevated;
        d.restore_point = op == Op::Uninstall && self.elevated && self.settings.auto_restore_point && n > 1;
        if n == 0 {
            d.blocked = Some("Nothing to do: every app here is already in that state or can't be handled here.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_apps(&mut self, op: Op, ids: Vec<String>, restore_first: bool, _now: f64) {
        let det = self.apps.detected.clone().unwrap_or_default();
        // Already installed apps are left alone on Install.
        let ids: Vec<String> = ids.into_iter().filter(|id| !(op == Op::Install && det.installed.contains_key(id))).collect();
        let jobs: Vec<Job> = ids.iter().filter_map(|id| self.apps.catalogue.get(id)).map(|a| Job { app: a.clone(), op }).collect();
        if jobs.is_empty() {
            return;
        }
        let stages = Arc::new(Mutex::new(vec![Stage::Queued; jobs.len()]));
        self.apps.queue = Some(QueueView {
            op,
            ids: jobs.iter().map(|j| j.app.id.clone()).collect(),
            names: jobs.iter().map(|j| j.app.name.clone()).collect(),
            stages: stages.clone(),
            summary: None,
        });
        let dry = self.settings.dry_run;
        let ctx = self.ctx.clone();
        let task = task::spawn("apps", self.waker(), move |r| {
            if restore_first {
                r.progress(None, "Creating a restore point first…");
                restore::create(&format!("Before uninstalling {}", count(jobs.len(), "app")), dry)?;
            }
            let flag = r.cancel_flag();
            let summary = engine::run(
                &jobs,
                Arc::new(engine::RealBackend),
                dry,
                Arc::new(move || flag.load(std::sync::atomic::Ordering::Relaxed)),
                Arc::new(move |i, st| {
                    if let Ok(mut s) = stages.lock() {
                        s[i] = st;
                    }
                    ctx.request_repaint();
                }),
            );
            Ok(JobResult::AppsDone { op, summary, dry_run: dry })
        });
        self.jobs.push(AppJob { kind: JobKind::Apps, task });
    }

    pub fn cancel_apps(&mut self) {
        for j in &self.jobs {
            if j.kind == JobKind::Apps {
                j.task.cancel();
            }
        }
    }

    fn start_winget_check(&mut self, id: String) {
        let task = task::spawn("winget show", self.waker(), move |_| Ok(JobResult::WingetShow(winget::show(&id)?)));
        self.jobs.push(AppJob { kind: JobKind::WingetCheck, task });
    }

    pub fn start_winget_repair(&mut self) {
        let dry = self.settings.dry_run;
        let task = task::spawn("winget repair", self.waker(), move |r| {
            r.progress(None, "Setting up winget…");
            Ok(JobResult::WingetRepaired(winget::repair(dry)?))
        });
        self.jobs.push(AppJob { kind: JobKind::WingetRepair, task });
    }

    /// Called by drain_jobs with what finished.
    pub fn apps_finished(&mut self, result: JobResult, now: f64) {
        match result {
            JobResult::AppsDetected { detected, winget } => {
                if let Some(p) = &detected.winget_problem {
                    tracing::warn!("winget detection: {p}");
                }
                self.apps.detected = Some(detected);
                self.apps.winget = Some(winget);
            }
            JobResult::AppsDone { op, summary, dry_run } => {
                let head = summary.headline(op);
                let kind = if summary.failed > 0 { ToastKind::Error } else { ToastKind::Success };
                self.toasts.push(kind, &if dry_run { format!("Dry run: {head}") } else { head }, now);
                if let Some(q) = self.apps.queue.as_mut() {
                    q.summary = Some((summary, dry_run));
                }
                self.apps.selected.clear();
                self.start_detect();
            }
            JobResult::WingetShow(info) => self.apps.form.checked = Some(Ok(info)),
            JobResult::WingetRepaired(msg) => {
                self.toasts.push(ToastKind::Success, &msg, now);
                self.start_detect();
            }
            _ => {}
        }
    }
}

fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

// ------------------------------------------------------------------ page

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    if !app.apps.started_detect {
        app.apps.started_detect = true;
        if app.apps.selected.is_empty() {
            app.apps.preselect_bundle();
        }
        app.start_detect();
    }
    ui::page_title(ui, &pal, "Apps", "Install, update and remove apps in one go: winget first, the vendor's own signed download when an app isn't on winget.");

    if app.apps.winget == Some(None) {
        let busy = app.busy(JobKind::WingetRepair);
        if ui::banner(
            ui,
            &pal,
            Glyph::Warn,
            AMBER,
            "winget isn't set up yet",
            "Fresh Windows installs sometimes need App Installer registered first. MotionTool can do it (from Microsoft's own package, signature checked).",
            Some(if busy { "Setting up…" } else { "Set up winget" }),
        ) && !busy
        {
            app.start_winget_repair();
        }
        ui.add_space(14.0);
    }
    for p in app.apps.problems.clone().iter().take(3) {
        ui::banner(ui, &pal, Glyph::Warn, AMBER, "A custom app entry was ignored", p, None);
        ui.add_space(10.0);
    }

    queue_card(app, ui, now);
    toolbar(app, ui, now);
    bundles(app, ui, now);
    categories(app, ui);
    grid(app, ui, now, reduced);
    custom_card(app, ui, now);
    let _ = pal;
}

fn toolbar(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let running = app.busy(JobKind::Apps);
    let detecting = app.busy(JobKind::DetectApps);
    let sel: Vec<String> = app.apps.catalogue.apps.iter().filter(|a| app.apps.selected.contains(&a.id)).map(|a| a.id.clone()).collect();
    let to_install = sel.iter().filter(|id| !app.apps.installed(id)).count();
    let installed_sel: Vec<String> = sel.iter().filter(|id| app.apps.installed(id)).cloned().collect();
    let updates: Vec<String> = app.apps.detected.as_ref().map(|d| app.apps.catalogue.apps.iter().filter(|a| d.updates.contains_key(&a.id)).map(|a| a.id.clone()).collect()).unwrap_or_default();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let label = if to_install > 0 { format!("Install selected ({to_install})") } else { "Install selected".into() };
        if button_icon(ui, &pal, Some(Glyph::Package), &label, Kind::Primary, to_install > 0 && !running).clicked() {
            app.ask_apps(Op::Install, sel.clone(), now);
        }
        let up = if updates.is_empty() { "Upgrade all".to_string() } else { format!("Upgrade all ({})", updates.len()) };
        if button(ui, &pal, &up, Kind::Secondary, !updates.is_empty() && !running).clicked() {
            app.ask_apps(Op::Upgrade, updates.clone(), now);
        }
        let un = if installed_sel.is_empty() { "Uninstall".to_string() } else { format!("Uninstall ({})", installed_sel.len()) };
        if button_icon(ui, &pal, Some(Glyph::Trash), &un, Kind::Secondary, !installed_sel.is_empty() && !running).clicked() {
            app.ask_apps(Op::Uninstall, installed_sel.clone(), now);
        }
        if button(ui, &pal, "Clear", Kind::Ghost, !sel.is_empty()).clicked() {
            app.apps.selected.clear();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if detecting { "Checking…" } else { "Detect installed" };
            if button_icon(ui, &pal, Some(Glyph::Check), label, Kind::Ghost, !detecting && !running).clicked() {
                app.start_detect();
            }
            // Search box.
            let w = (ui.available_width() - 12.0).clamp(140.0, 260.0);
            let frame = egui::Frame::new()
                .fill(pal.text.gamma_multiply(0.05))
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(corner(9.0))
                .inner_margin(egui::Margin { left: 30, right: 10, top: 7, bottom: 7 })
                .show(ui, |ui| {
                    let edit = egui::TextEdit::singleline(&mut app.apps.search).hint_text("Search apps").frame(egui::Frame::NONE).desired_width(w - 40.0).font(regular(13.0));
                    ui.add(edit);
                });
            let r = frame.response.rect;
            search_icon(ui.painter(), pos2(r.left() + 16.0, r.center().y), pal.muted);
        });
    });
}

fn search_icon(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    p.circle_stroke(c + vec2(-1.0, -1.0), 4.6, Stroke::new(1.5, color));
    p.line_segment([c + vec2(2.4, 2.4), c + vec2(5.5, 5.5)], Stroke::new(1.6, color));
}

fn bundles(app: &mut ToolApp, ui: &mut Ui, _now: f64) {
    let pal = app.look.pal.clone();
    let bundles = app.apps.catalogue.bundles.clone();
    for b in bundles {
        ui.add_space(14.0);
        let usable: Vec<String> = b.apps.iter().filter(|id| app.apps.catalogue.get(id).is_some_and(|a| a.method() != Method::Unavailable)).cloned().collect();
        let all_on = !usable.is_empty() && usable.iter().all(|id| app.apps.selected.contains(id));
        let installed = b.apps.iter().filter(|id| app.apps.installed(id)).count();
        egui::Frame::new()
            .fill(mix(ui::card_fill(&pal), pal.accent, if all_on { 0.10 } else { 0.05 }))
            .stroke(Stroke::new(1.0, mix(pal.border, pal.accent, if all_on { 0.55 } else { 0.25 })))
            .corner_radius(corner(14.0))
            .inner_margin(egui::Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                    ui.painter().rect_filled(r, corner(11.0), pal.accent.gamma_multiply(0.16));
                    glyph(ui.painter(), Glyph::Rocket, r.center(), 18.0, pal.accent);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(&b.name).font(semibold(15.5)).color(pal.text));
                        let names: Vec<String> = b.apps.iter().filter_map(|id| app.apps.catalogue.get(id)).map(|a| a.name.clone()).collect();
                        let sub = format!("{} · {} installed · {}", count(b.apps.len(), "app"), installed, names.join(", "));
                        let g = one_line(ui, &sub, regular(12.5), pal.muted, ui.available_width() - 200.0);
                        ui.label(egui::WidgetText::Galley(g));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if all_on { "Untick bundle" } else { "Tick bundle" };
                        if button(ui, &pal, label, if all_on { Kind::Secondary } else { Kind::Primary }, !usable.is_empty()).clicked() {
                            for id in &usable {
                                if all_on {
                                    app.apps.selected.remove(id);
                                } else {
                                    app.apps.selected.insert(id.clone());
                                }
                            }
                        }
                    });
                });
            });
    }
}

fn categories(app: &mut ToolApp, ui: &mut Ui) {
    let pal = app.look.pal.clone();
    ui.add_space(16.0);
    let mut cats: Vec<Option<String>> = vec![None];
    cats.extend(app.apps.catalogue.categories().into_iter().map(Some));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for c in cats {
            let label = c.clone().unwrap_or_else(|| "All".into());
            let n = match &c {
                None => app.apps.catalogue.apps.len(),
                Some(c) => app.apps.catalogue.apps.iter().filter(|a| &a.category == c).count(),
            };
            let on = app.apps.category == c;
            let text = format!("{label}  {n}");
            let w = ui::text_width(ui, &text, semibold(12.0)) + 22.0;
            let (r, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let t = ui.ctx().animate_bool_with_time(Id::unique(("cat", &label)), on, 0.18);
            let hover = ui.ctx().animate_bool_with_time(Id::unique(("cat-h", &label)), resp.hovered(), 0.12);
            let p = ui.painter();
            p.rect_filled(r, corner(14.0), mix(pal.text.gamma_multiply(0.05 + 0.04 * hover), pal.accent, t));
            if t < 0.5 {
                p.rect_stroke(r, corner(14.0), Stroke::new(1.0, pal.border), StrokeKind::Inside);
            }
            let fg = mix(pal.text, pal.on_accent, t);
            p.text(pos2(r.left() + 11.0, r.center().y), Align2::LEFT_CENTER, &label, semibold(12.0), fg);
            let lw = ui::text_width(ui, &label, semibold(12.0));
            p.text(pos2(r.left() + 11.0 + lw + 6.0, r.center().y), Align2::LEFT_CENTER, n.to_string(), regular(11.0), fg.gamma_multiply(0.65));
            if resp.clicked() {
                app.apps.category = c;
            }
        }
    });
    ui.add_space(12.0);
}

fn visible(app: &ToolApp) -> Vec<AppEntry> {
    let q = app.apps.search.trim().to_lowercase();
    let mut list: Vec<AppEntry> = app
        .apps
        .catalogue
        .apps
        .iter()
        .filter(|a| app.apps.category.as_ref().is_none_or(|c| &a.category == c))
        .filter(|a| q.is_empty() || q.split_whitespace().all(|w| a.haystack().contains(w)))
        .cloned()
        .collect();
    // Category order, then name.
    let order = app.apps.catalogue.categories();
    list.sort_by_key(|a| (order.iter().position(|c| c == &a.category).unwrap_or(99), a.name.to_lowercase()));
    list
}

fn grid(app: &mut ToolApp, ui: &mut Ui, now: f64, reduced: bool) {
    let pal = app.look.pal.clone();
    let list = visible(app);
    if list.is_empty() {
        card(ui, &pal, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(10.0);
                ui.label(egui::RichText::new("No apps match").font(semibold(15.0)).color(pal.text));
                para(ui, "Try another word, or add it yourself below.", 13.0, pal.muted);
                ui.add_space(10.0);
            });
        });
        return;
    }
    let width = ui.available_width();
    let cols = ((width + 10.0) / (MIN_TILE_W + 10.0)).floor().max(1.0) as usize;
    let tile_w = (width - 10.0 * (cols as f32 - 1.0)) / cols as f32;
    let queue_stage = |id: &str| -> Option<Stage> {
        let q = app.apps.queue.as_ref()?;
        let i = q.ids.iter().position(|x| x == id)?;
        q.stages.lock().ok().map(|s| s[i].clone())
    };
    let mut last_cat = String::new();
    let mut i = 0;
    let mut toggles: Vec<String> = Vec::new();
    while i < list.len() {
        if app.apps.category.is_none() && app.apps.search.trim().is_empty() && list[i].category != last_cat {
            last_cat = list[i].category.clone();
            section(ui, &pal, &last_cat);
        }
        // A row: apps of the same category (when grouped).
        let mut row = Vec::new();
        while row.len() < cols && i < list.len() {
            if !row.is_empty() && app.apps.category.is_none() && app.apps.search.trim().is_empty() && list[i].category != last_cat {
                break;
            }
            row.push(i);
            i += 1;
        }
        let (rect, _) = ui.allocate_exact_size(vec2(width, TILE_H), Sense::hover());
        for (k, &idx) in row.iter().enumerate() {
            let a = &list[idx];
            let r = Rect::from_min_size(pos2(rect.left() + k as f32 * (tile_w + 10.0), rect.top()), vec2(tile_w, TILE_H));
            let appear = anim::ease_out_cubic(anim::progress(now, app.route_since + 0.02 * idx.min(16) as f64, 0.35, reduced));
            if appear < 1.0 {
                ui.ctx().request_repaint();
            }
            let r = r.translate(vec2(0.0, 6.0 * (1.0 - appear)));
            let stage = queue_stage(&a.id);
            let tex = if a.custom { None } else { app.apps.icons.get(ui.ctx(), &a.id) };
            if tile(app, ui, &pal, r, a, stage, tex, now, reduced, appear) {
                toggles.push(a.id.clone());
            }
        }
        ui.add_space(10.0);
    }
    for id in toggles {
        if !app.apps.selected.remove(&id) {
            app.apps.selected.insert(id);
        }
    }
}

/// One app. Returns true when its tick was toggled.
#[allow(clippy::too_many_arguments)]
fn tile(app: &ToolApp, ui: &mut Ui, pal: &Palette, r: Rect, a: &AppEntry, stage: Option<Stage>, tex: Option<egui::TextureHandle>, now: f64, reduced: bool, appear: f32) -> bool {
    let available = a.method() != Method::Unavailable;
    let selected = app.apps.selected.contains(&a.id);
    let det = app.apps.detected.as_ref();
    let installed = det.and_then(|d| d.installed.get(&a.id));
    let update = det.and_then(|d| d.updates.get(&a.id));
    let id = Id::unique(("app-tile", &a.id));
    let resp = ui.interact(r, id, if available { Sense::click() } else { Sense::hover() });
    let hover = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered(), 0.14);
    let sel_t = ui.ctx().animate_bool_with_time(id.with("s"), selected, if reduced { 0.0 } else { 0.18 });
    let p = ui.painter().clone();
    let fill = mix(mix(ui::card_fill(pal), pal.text, 0.025 * hover), pal.accent, 0.08 * sel_t);
    p.rect_filled(r, corner(12.0), fill.gamma_multiply(appear));
    p.rect_stroke(r, corner(12.0), Stroke::new(1.0, mix(pal.border, pal.accent, 0.55 * sel_t).gamma_multiply(appear)), StrokeKind::Inside);

    // Monogram tile.
    let icon = Rect::from_min_size(r.min + vec2(14.0, 14.0), vec2(40.0, 40.0));
    if let Some(tex) = &tex {
        // The app's own logo on a soft plate.
        p.rect_filled(icon, corner(10.0), pal.text.gamma_multiply(if pal.dark { 0.07 } else { 0.05 }));
        let img = Rect::from_center_size(icon.center(), vec2(30.0, 30.0));
        p.image(tex.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(appear));
    } else {
        let base = monogram_color(&a.name);
        p.rect_filled(icon, corner(10.0), mix(base, pal.background, if pal.dark { 0.15 } else { 0.0 }));
        p.text(icon.center(), Align2::CENTER_CENTER, monogram(&a.name), semibold(15.0), Color32::WHITE);
    }
    if installed.is_some() {
        // Installed: a tick badge on the icon.
        let c = icon.right_bottom() + vec2(-2.0, -2.0);
        p.circle_filled(c, 8.5, pal.success);
        p.circle_stroke(c, 8.5, Stroke::new(2.0, fill));
        glyph(&p, Glyph::Check, c, 9.0, Color32::WHITE);
    }

    // Tick box.
    let mut toggled = false;
    if available {
        let cb = Rect::from_center_size(pos2(r.right() - 22.0, r.top() + 24.0), vec2(18.0, 18.0));
        toggled |= checkbox_at(ui, pal, cb, id.with("cb"), selected, reduced);
        toggled |= resp.clicked();
    }

    let x = icon.right() + 12.0;
    let tw = r.right() - x - 44.0;
    let name = one_line(ui, &a.name, semibold(14.0), pal.text, tw);
    p.galley(pos2(x, r.top() + 13.0), name, pal.text);
    let desc = if a.description.is_empty() { a.winget.clone().unwrap_or_default() } else { a.description.clone() };
    let g = one_line(ui, &desc, regular(12.0), pal.muted, tw);
    p.galley(pos2(x, r.top() + 33.0), g, pal.muted);

    // Badges.
    let y = r.bottom() - 20.0;
    let mut bx = r.left() + 14.0;
    let right_limit = r.right() - 10.0;
    if det.is_none() {
        // Still checking what's installed.
        skeleton(&p, Rect::from_min_size(pos2(bx, y - 9.0), vec2(78.0, 18.0)), pal, now, reduced);
        bx += 84.0;
        ui.ctx().request_repaint();
    }
    let mut add = |text: &str, icon: Option<Glyph>, c: Color32| {
        let w = ui::text_width(ui, text, semibold(11.0)) + 16.0 + if icon.is_some() { 14.0 } else { 0.0 };
        if bx + w <= right_limit {
            pill_icon(ui, &p, pos2(bx, y), icon, text, c, pal);
            bx += w + 5.0;
        }
    };
    if let Some(i) = installed {
        let v = if i.version.is_empty() || i.version == "Unknown" { "Installed".to_string() } else { format!("Installed {}", short_version(&i.version)) };
        add(&v, None, pal.success);
    }
    if let Some(v) = update {
        add(&format!("Update {}", short_version(v)), None, pal.accent);
    }
    match a.method() {
        Method::Unavailable => add("Needs URL", Some(Glyph::Warn), AMBER),
        Method::Direct(_) => add("Vendor download", None, pal.muted),
        Method::Winget(_) => {}
    }
    if a.open_source {
        add("Open source", None, pal.muted);
    }
    if a.custom {
        add("Yours", None, pal.accent);
    }
    if a.note.is_some() && available {
        add("Note", Some(Glyph::Info), AMBER);
    }

    // Progress while it's in the queue.
    if let Some(st) = &stage {
        let bar = Rect::from_min_max(pos2(r.left() + 12.0, r.bottom() - 5.0), pos2(r.right() - 12.0, r.bottom() - 2.0));
        let (frac, color, label) = stage_look(st, pal);
        if !st.finished() || matches!(st, Stage::Failed(_)) {
            p.rect_filled(bar, corner(1.5), pal.text.gamma_multiply(0.08));
        }
        match frac {
            Some(f) => {
                let f = ui.ctx().animate_value_with_time(id.with("prog"), f, if reduced { 0.0 } else { 0.25 });
                if f > 0.0 {
                    p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * f, bar.height())), corner(1.5), color);
                }
            }
            None if !reduced => {
                // Indeterminate: a soft segment gliding along.
                let t = ((now * 0.8) % 1.0) as f32;
                let seg = bar.width() * 0.3;
                let x0 = bar.left() - seg + (bar.width() + seg) * t;
                let s = Rect::from_min_max(pos2(x0.max(bar.left()), bar.top()), pos2((x0 + seg).min(bar.right()), bar.bottom()));
                p.rect_filled(s, corner(1.5), color);
                ui.ctx().request_repaint();
            }
            None => {
                p.rect_filled(bar, corner(1.5), color.gamma_multiply(0.5));
            }
        }
        p.text(pos2(r.right() - 14.0, r.bottom() - 20.0), Align2::RIGHT_CENTER, label, semibold(11.0), color);
    }

    let mut tip = String::new();
    if let Some(w) = &a.winget {
        tip.push_str(&format!("winget: {w}"));
    } else if let Method::Direct(f) = a.method() {
        tip.push_str(&format!("Download: {}", catalogue::https_host(&f.url).unwrap_or_default()));
    }
    if let Some(n) = &a.note {
        tip.push_str(&format!("\n\n{n}"));
    }
    if let Some(Stage::Failed(m) | Stage::Skipped(m) | Stage::Done(m)) = &stage {
        tip.push_str(&format!("\n\n{m}"));
    }
    if !tip.is_empty() {
        resp.on_hover_text(tip);
    }
    toggled
}

fn stage_look(s: &Stage, pal: &Palette) -> (Option<f32>, Color32, String) {
    match s {
        Stage::Queued => (Some(0.0), pal.muted, "Queued".into()),
        Stage::Downloading(Some(f)) => (Some(*f * 0.7), pal.accent, format!("Downloading {}%", (f * 100.0).round() as i32)),
        Stage::Downloading(None) => (None, pal.accent, "Downloading".into()),
        Stage::Downloaded => (Some(0.7), pal.accent, "Waiting to install".into()),
        Stage::Verifying => (Some(0.75), pal.accent, "Checking".into()),
        Stage::Working => (None, pal.accent, "Working".into()),
        Stage::Done(_) => (Some(1.0), pal.success, "Done".into()),
        Stage::Skipped(_) => (Some(1.0), pal.muted, "Skipped".into()),
        Stage::Failed(_) => (Some(1.0), pal.danger, "Failed".into()),
        Stage::Cancelled => (Some(0.0), pal.muted, "Cancelled".into()),
    }
}

fn short_version(v: &str) -> String {
    if v.chars().count() > 14 {
        format!("{}…", v.chars().take(13).collect::<String>())
    } else {
        v.to_string()
    }
}

pub fn monogram(name: &str) -> String {
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '-').filter(|w| !w.is_empty()).collect();
    let first = |w: &str| w.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    match words.as_slice() {
        [] => "?".into(),
        [one] => {
            let mut cs = one.chars().filter(|c| c.is_alphanumeric());
            let a = cs.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            let b = cs.next().map(|c| c.to_lowercase().to_string()).unwrap_or_default();
            format!("{a}{b}")
        }
        [a, b, ..] => format!("{}{}", first(a), first(b)),
    }
}

/// A stable colour per app name.
pub fn monogram_color(name: &str) -> Color32 {
    let h = name.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    let hue = (h % 360) as f32 / 360.0;
    Hsva::new(hue, 0.55, 0.72, 1.0).into()
}

// ------------------------------------------------------------------ queue

fn queue_card(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let running = app.busy(JobKind::Apps);
    let Some(q) = app.apps.queue.as_ref() else { return };
    let stages = q.stages.lock().map(|s| s.clone()).unwrap_or_default();
    let done = stages.iter().filter(|s| s.finished()).count();
    let total = stages.len().max(1);
    let op = q.op;
    let names = q.names.clone();
    let summary = q.summary.clone();
    let cancelling = app.jobs.iter().any(|j| j.kind == JobKind::Apps && j.task.is_cancelling());
    let mut dismiss = false;
    let mut cancel = false;
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 20.0, pal.accent.gamma_multiply(0.14));
            if running {
                crate::ui::sidebar::spinner(ui.painter(), r.center(), 11.0, pal.accent, now, app.reduced());
                ui.ctx().request_repaint();
            } else {
                glyph(ui.painter(), if summary.as_ref().is_some_and(|s| s.0.failed > 0) { Glyph::Warn } else { Glyph::Check }, r.center(), 18.0, pal.accent);
            }
            ui.add_space(6.0);
            ui.vertical(|ui| {
                let title = match (&summary, running) {
                    (Some((s, dry)), _) => format!("{}{}", if *dry { "Dry run: " } else { "" }, s.headline(op)),
                    (None, _) => format!("{} {} of {}…", match op {
                        Op::Install => "Installing",
                        Op::Upgrade => "Updating",
                        Op::Uninstall => "Uninstalling",
                    }, (done + 1).min(total), total),
                };
                ui.label(egui::RichText::new(title).font(semibold(15.0)).color(pal.text));
                let current = stages.iter().position(|s| matches!(s, Stage::Working | Stage::Verifying)).map(|i| names[i].clone());
                let sub = match (&summary, current) {
                    (Some(_), _) => "Hover an app for details.".to_string(),
                    (None, Some(n)) => format!("Now: {n}. Direct downloads run alongside; installs go one at a time."),
                    (None, None) => "Direct downloads run alongside; installs go one at a time.".into(),
                };
                para(ui, &sub, 12.5, pal.muted);
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if running {
                    if button(ui, &pal, if cancelling { "Stopping…" } else { "Stop after this app" }, Kind::Secondary, !cancelling).clicked() {
                        cancel = true;
                    }
                } else if button(ui, &pal, "Done", Kind::Secondary, true).clicked() {
                    dismiss = true;
                }
            });
        });
        ui.add_space(10.0);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
        ui.painter().rect_filled(bar, corner(3.0), pal.text.gamma_multiply(0.08));
        let f = ui.ctx().animate_value_with_time(Id::unique("apps-overall"), done as f32 / total as f32, 0.3);
        ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * f, bar.height())), corner(3.0), pal.accent);
        if let Some((s, _)) = &summary {
            ui.add_space(10.0);
            for (name, st) in s.lines.iter().filter(|(_, st)| !matches!(st, Stage::Done(_))).take(8) {
                let (_, color, label) = stage_look(st, &pal);
                let why = match st {
                    Stage::Failed(m) | Stage::Skipped(m) => m.clone(),
                    _ => String::new(),
                };
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
                let p = ui.painter();
                p.circle_filled(pos2(r.left() + 5.0, r.center().y), 3.0, color);
                p.text(pos2(r.left() + 16.0, r.center().y), Align2::LEFT_CENTER, format!("{name}: {label}"), semibold(12.5), pal.text);
                let lw = ui::text_width(ui, &format!("{name}: {label}"), semibold(12.5));
                let g = one_line(ui, &why, regular(12.0), pal.muted, r.width() - lw - 30.0);
                p.galley(pos2(r.left() + 26.0 + lw, r.center().y - g.size().y / 2.0), g, pal.muted);
            }
        }
    });
    ui.add_space(14.0);
    if cancel {
        app.cancel_apps();
    }
    if dismiss {
        app.apps.queue = None;
    }
}

// ------------------------------------------------------------------ custom apps

fn field(ui: &mut Ui, pal: &Palette, label: &str, value: &mut String, hint: &str, width: f32) {
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.label(egui::RichText::new(label).font(semibold(11.5)).color(pal.faint));
        ui.add_space(3.0);
        egui::Frame::new()
            .fill(pal.text.gamma_multiply(0.05))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(corner(8.0))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.add(egui::TextEdit::singleline(value).hint_text(hint).frame(egui::Frame::NONE).desired_width(width - 22.0).font(regular(13.0)));
            });
    });
}

fn custom_card(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    section(ui, &pal, "Your own apps");
    let checking = app.busy(JobKind::WingetCheck);
    let mut save = false;
    let mut remove: Option<String> = None;
    let mut check: Option<String> = None;
    let customs: Vec<AppEntry> = app.apps.catalogue.apps.iter().filter(|a| a.custom).cloned().collect();
    card(ui, &pal, |ui| {
        let f = &mut app.apps.form;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 160.0).max(200.0));
                ui.label(egui::RichText::new("Add an app that isn't listed").font(semibold(15.0)).color(pal.text));
                para(ui, "By winget id (checked with winget first), or by the vendor's own https download with the domains it may come from and a signer or hash to check.", 12.5, pal.muted);
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if button(ui, &pal, if f.open { "Close" } else { "Add app" }, Kind::Secondary, true).clicked() {
                    f.open = !f.open;
                }
            });
        });
        for a in &customs {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let how = a.winget.clone().unwrap_or_else(|| "vendor download".into());
                ui.label(egui::RichText::new(format!("{}  ·  {}  ·  {}", a.name, a.category, how)).font(regular(13.0)).color(pal.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(ui, &pal, "Remove", Kind::Ghost, true).clicked() {
                        remove = Some(a.id.clone());
                    }
                });
            });
        }
        if !f.open {
            return;
        }
        ui.add_space(14.0);
        let w = ((ui.available_width() - 24.0) / 3.0).max(150.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            field(ui, &pal, "NAME", &mut f.name, "e.g. Obsidian", w);
            field(ui, &pal, "CATEGORY", &mut f.category, "Utilities", w);
            field(ui, &pal, "DESCRIPTION", &mut f.description, "optional", w);
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let mut direct = f.direct;
            ui::checkbox(ui, &pal, &mut direct, "Not on winget: use the vendor's download", false);
            f.direct = direct;
        });
        ui.add_space(8.0);
        if !f.direct {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                field(ui, &pal, "WINGET ID", &mut f.winget, "Publisher.App", w * 2.0 + 12.0);
                ui.vertical(|ui| {
                    ui.add_space(17.0);
                    if button(ui, &pal, if checking { "Checking…" } else { "Check" }, Kind::Secondary, !checking && catalogue::valid_winget_id(f.winget.trim())).clicked() {
                        check = Some(f.winget.trim().to_string());
                    }
                });
            });
            match &f.checked {
                Some(Ok(info)) => {
                    ui.add_space(6.0);
                    let same = info.id.eq_ignore_ascii_case(f.winget.trim());
                    let text = format!("Found {} {} by {} ({})", info.name, info.version, if info.publisher.is_empty() { "?" } else { &info.publisher }, info.id);
                    para(ui, &text, 12.5, if same { pal.success } else { AMBER });
                }
                Some(Err(e)) => {
                    ui.add_space(6.0);
                    para(ui, e, 12.5, pal.danger);
                }
                None => {}
            }
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                field(ui, &pal, "DOWNLOAD URL (HTTPS)", &mut f.url, "https://vendor.com/setup.exe", w * 2.0 + 12.0);
                field(ui, &pal, "ALLOWED DOMAINS", &mut f.domains, "vendor.com", w);
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                field(ui, &pal, "SIGNED BY (CERTIFICATE NAME)", &mut f.signer, "Vendor Ltd", w);
                field(ui, &pal, "SILENT ARGUMENTS", &mut f.silent_args, "/S  (empty: shows its window)", w);
            });
        }
        if let Some(e) = &f.error {
            ui.add_space(8.0);
            para(ui, e, 12.5, pal.danger);
        }
        ui.add_space(12.0);
        if button_icon(ui, &pal, Some(Glyph::Check), "Save app", Kind::Primary, !f.name.trim().is_empty()).clicked() {
            save = true;
        }
    });
    if let Some(id) = check {
        app.apps.form.checked = None;
        app.start_winget_check(id);
    }
    if let Some(id) = remove {
        let left: Vec<AppEntry> = customs.into_iter().filter(|a| a.id != id).collect();
        match catalogue::save_custom(&left) {
            Ok(()) => app.toasts.push(ToastKind::Success, "Removed your app entry", now),
            Err(e) => app.toasts.push(ToastKind::Error, &e.to_string(), now),
        }
        app.apps.reload_catalogue();
    } else if save {
        save_custom(app, now);
    }
}

fn slug(name: &str) -> String {
    let s: String = name.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if s.is_empty() {
        "custom-app".into()
    } else {
        s
    }
}

fn save_custom(app: &mut ToolApp, now: f64) {
    let f = &app.apps.form;
    let mut entry = AppEntry {
        id: slug(&f.name),
        name: f.name.trim().to_string(),
        category: if f.category.trim().is_empty() { "Other".into() } else { f.category.trim().to_string() },
        description: f.description.trim().to_string(),
        open_source: false,
        icon: None,
        homepage: None,
        winget: None,
        detect_name: Some(f.name.trim().to_string()),
        note: None,
        needs_url: false,
        fallback: None,
        custom: true,
    };
    if f.direct {
        let domains: Vec<String> = f.domains.split([',', ' ']).map(str::trim).filter(|d| !d.is_empty()).map(str::to_string).collect();
        entry.fallback = Some(Fallback {
            url: f.url.trim().to_string(),
            domains,
            sha256: None,
            signer: (!f.signer.trim().is_empty()).then(|| f.signer.trim().to_string()),
            kind: if f.url.to_lowercase().trim_end().ends_with(".msi") { InstallerKind::Msi } else { InstallerKind::Exe },
            silent_args: f.silent_args.trim().to_string(),
        });
        if f.signer.trim().is_empty() {
            app.apps.form.error = Some("Give the name on the installer's signature (right-click it › Properties › Digital Signatures) so MotionTool can check it.".into());
            return;
        }
    } else {
        let id = f.winget.trim().to_string();
        let verified = matches!(&f.checked, Some(Ok(info)) if info.id.eq_ignore_ascii_case(&id));
        if !verified {
            app.apps.form.error = Some("Press Check first so winget confirms the id exists.".into());
            return;
        }
        entry.winget = Some(id);
        if let Some(Ok(info)) = &f.checked {
            entry.homepage = (!info.homepage.is_empty()).then(|| info.homepage.clone());
            entry.open_source = ["MIT", "GPL", "Apache", "BSD", "MPL"].iter().any(|l| info.license.contains(l));
            if entry.description.is_empty() {
                entry.description = info.description.chars().take(90).collect();
            }
        }
    }
    if let Err(e) = catalogue::validate_entry(&entry) {
        app.apps.form.error = Some(e);
        return;
    }
    let mut customs = catalogue::load_custom().unwrap_or_default();
    customs.retain(|a| a.id != entry.id);
    let name = entry.name.clone();
    let id = entry.id.clone();
    customs.push(entry);
    match catalogue::save_custom(&customs) {
        Ok(()) => {
            app.toasts.push(ToastKind::Success, &format!("Added {name} to your apps"), now);
            app.apps.form = CustomForm { category: "Utilities".into(), ..Default::default() };
            app.apps.reload_catalogue();
            app.apps.selected.insert(id);
        }
        Err(e) => app.apps.form.error = Some(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monograms_and_slugs() {
        assert_eq!(monogram("Steam"), "St");
        assert_eq!(monogram("Free Download Manager"), "FD");
        assert_eq!(monogram("7-Zip"), "7Z");
        assert_eq!(monogram("Notepad++"), "No");
        assert_eq!(slug("My App 2!"), "my-app-2");
        assert_eq!(slug("!!"), "custom-app");
        assert_eq!(monogram_color("Steam"), monogram_color("Steam"));
    }
}
