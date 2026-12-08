//! Fresh Install: the home screen. Pick a profile (found on a USB stick, saved,
//! a starting point, this PC's own setup, or a gist), review exactly what will
//! happen, run it, and get a summary with a restart prompt.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, pos2, vec2, Align2, Color32, Id, Rect, Sense, Stroke, Ui};
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::apps::Stage;
use motiontool_core::fresh::{self, Event, Outcome, Plan, Prepared, Report, StepKind, StepResult};
use motiontool_core::history::DiffLine;
use motiontool_core::profile::{self, Profile, Severity, Source};
use motiontool_core::{format, gpu, task, tweaks, Error};

use crate::app::{Job, JobKind, JobResult, Route, ToolApp};
use crate::pages::startup::switch;
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, checkbox_at, corner, glyph, para, pill, section, Glyph, Kind, AMBER};

/// The run, as the background job reports it.
#[derive(Default)]
pub struct Live {
    pub step: Option<StepKind>,
    pub status: String,
    pub results: Vec<StepResult>,
    pub stages: HashMap<(StepKind, usize), Stage>,
}

pub struct RunView {
    pub steps: Vec<StepKind>,
    pub runtimes: Vec<String>,
    pub apps: Vec<String>,
    pub live: Arc<Mutex<Live>>,
    pub started: f64,
}

/// A profile file found nearby or saved: path, what it held, and whether it sits on a USB stick.
pub type Found = (PathBuf, Result<Profile, String>, bool);

#[derive(Default)]
pub struct FreshView {
    /// Profiles beside MotionTool / on USB sticks, and saved ones (read on first show).
    pub found: Option<Vec<Found>>,
    pub source_text: String,
    pub profile: Option<Profile>,
    pub source_label: String,
    pub prep: Option<Arc<Prepared>>,
    /// Unticked apps and optimise items ("power", "dns", "services" or a tweak id).
    pub off_apps: HashSet<String>,
    pub off_opt: HashSet<String>,
    pub open: HashSet<StepKind>,
    pub run: Option<RunView>,
    pub report: Option<Report>,
    pub shown_at: f64,
}

impl FreshView {
    /// The profile with what's unticked taken out: what's planned and saved.
    pub fn effective(&self, tcat: &tweaks::Catalogue) -> Option<Profile> {
        let mut p = self.profile.clone()?;
        p.apps.install.retain(|id| !self.off_apps.contains(id));
        p.apps.custom.retain(|c| !self.off_apps.contains(&c.id));
        let off_tweak = |id: &str| self.off_opt.contains(id);
        if p.tweak_ids(tcat).iter().any(|id| off_tweak(id)) {
            // Spell the tweaks out so unticking one from a preset sticks.
            let ids = p.tweak_ids(tcat);
            if ids.iter().any(|id| id.starts_with("updates-") && off_tweak(id)) {
                p.optimise.updates = None;
            }
            p.optimise.tweaks = ids.into_iter().filter(|id| !off_tweak(id) && !id.starts_with("updates-")).collect();
            p.optimise.preset = None;
        }
        if off_tweak("power") {
            p.optimise.power = None;
        }
        if off_tweak("dns") {
            p.optimise.dns = None;
        }
        if off_tweak("services") {
            p.optimise.services = "none".into();
        }
        Some(p)
    }

    pub fn plan(&self, tcat: &tweaks::Catalogue) -> Option<Plan> {
        let p = self.effective(tcat)?;
        Some(Plan::new(&p, self.prep.as_ref()?, tcat))
    }
}

fn read_found() -> Vec<(PathBuf, Result<Profile, String>, bool)> {
    let mut out: Vec<(PathBuf, Result<Profile, String>, bool)> = profile::nearby().into_iter().map(|p| (p.clone(), Profile::load(&p).map_err(|e| e.to_string()), true)).collect();
    for p in profile::in_dir(&profile::saved_dir()) {
        if !out.iter().any(|(q, _, _)| q == &p) {
            out.push((p.clone(), Profile::load(&p).map_err(|e| e.to_string()), false));
        }
    }
    out
}

impl ToolApp {
    fn fresh_prepare(&mut self) {
        if self.busy(JobKind::FreshPrepare) {
            return;
        }
        let task = task::spawn("prepare", self.waker(), |r| {
            let prep = fresh::prepare(&mut |s| {
                tracing::info!("prepare: {s}");
                r.progress(None, s)
            });
            tracing::info!("prepare done");
            Ok(JobResult::FreshPrepared(Box::new(prep)))
        });
        self.jobs.push(Job { kind: JobKind::FreshPrepare, task });
    }

    pub fn fresh_use(&mut self, p: Profile, label: String, now: f64) {
        let v = &mut self.fresh;
        v.profile = Some(p);
        v.source_label = label;
        v.off_apps.clear();
        v.off_opt.clear();
        v.report = None;
        v.shown_at = now;
        if v.prep.is_none() {
            self.fresh_prepare();
        }
    }

    pub(crate) fn fresh_load(&mut self, text: String) {
        let src = Source::parse(&text);
        if let Source::File(p) = &src {
            if !p.is_file() {
                self.toasts.push(ToastKind::Error, "No such file. Paste a path, a gist link or gist:<id>", 0.0);
                return;
            }
        }
        let task = task::spawn("profile", self.waker(), move |r| {
            r.progress(None, format!("Reading {}…", src.label()));
            let p = profile::fetch(&src)?;
            Ok(JobResult::ProfileLoaded { profile: Box::new(p), label: src.label() })
        });
        self.jobs.push(Job { kind: JobKind::ProfileLoad, task });
    }

    fn fresh_capture(&mut self) {
        let look = Some(profile::Look { theme: self.settings.theme.clone(), accent: self.settings.accent.clone() });
        let task = task::spawn("capture", self.waker(), move |r| {
            let p = profile::capture("This PC", look, &mut |s| r.progress(None, s));
            Ok(JobResult::ProfileLoaded { profile: Box::new(p), label: "This PC's setup, captured now".into() })
        });
        self.jobs.push(Job { kind: JobKind::ProfileLoad, task });
    }

    fn fresh_save(&mut self, to_usb: Option<PathBuf>, now: f64) {
        let tcat = tweaks::Catalogue::builtin();
        let Some(mut p) = self.fresh.effective(&tcat) else { return };
        if p.created.is_empty() {
            p.created = chrono::Local::now().format("%Y-%m-%d").to_string();
        }
        let path = match to_usb {
            Some(root) => root.join("MotionTool").join(profile::file_name(&p.name)),
            None => profile::saved_dir().join(profile::file_name(&p.name)),
        };
        match p.save(&path) {
            Ok(()) => {
                self.toasts.push(ToastKind::Success, &format!("Saved {}", path.display()), now);
                self.fresh.found = None;
            }
            Err(e) => self.toasts.push(ToastKind::Error, &format!("Couldn't save: {e}"), now),
        }
    }

    fn fresh_copy_for_gist(&mut self, ctx: &egui::Context, now: f64) {
        let tcat = tweaks::Catalogue::builtin();
        let Some(p) = self.fresh.effective(&tcat) else { return };
        ctx.copy_text(p.to_toml());
        let file = profile::file_name(&p.name);
        let _ = motiontool_core::cmd::open_url("https://gist.github.com/");
        self.toasts.push(ToastKind::Info, &format!("Copied. Paste it into a new gist named {file}, then load it on the new PC with the gist's link"), now);
    }

    pub fn ask_fresh_run(&mut self, now: f64) {
        let tcat = tweaks::Catalogue::builtin();
        let Some(plan) = self.fresh.plan(&tcat) else { return };
        let mut lines = Vec::new();
        let line = |target: String, after: String| DiffLine { target, before: String::new(), after, unchanged: false, note: None, needs_admin: true };
        for k in plan.steps() {
            match k {
                StepKind::RestorePoint => lines.push(line("Restore point".into(), "created first; nothing runs if it fails".into())),
                StepKind::Runtimes => lines.push(line(format!("Runtimes ({})", plan.runtimes.len()), "installed through winget".into())),
                StepKind::Apps => lines.push(line(format!("Apps ({})", plan.apps.len()), "installed through winget or the official download".into())),
                StepKind::Optimise => lines.push(line(format!("Optimise ({})", format::count(plan.optimise_count(), "change", "changes")), "each one undoable from History".into())),
                StepKind::Clean => lines.push(line(format!("Clean ({})", format::count(plan.clean.as_ref().map_or(0, |c| c.len()), "item", "items")), "caches deleted, files in use skipped".into())),
            }
        }
        let mut d = Dialog::new(DialogKind::FreshRun, "Set up this PC?".into(), "Runs these steps one after another. You can cancel between items; History keeps every setting change so it can be undone.".into(), lines, now);
        d.confirm = "Run setup".into();
        d.restore_point_available = false;
        d.blocked = (!self.elevated && !self.settings.dry_run).then(|| "Setting up needs admin rights: restart MotionTool as admin (or turn on Dry run in Settings to rehearse).".into());
        self.dialog = Some(d);
    }

    pub fn start_fresh_run(&mut self, now: f64) {
        let tcat = tweaks::Catalogue::builtin();
        let Some(plan) = self.fresh.plan(&tcat) else { return };
        let live = Arc::new(Mutex::new(Live::default()));
        self.fresh.run = Some(RunView {
            steps: plan.steps(),
            runtimes: plan.runtimes.iter().map(|a| a.name.clone()).collect(),
            apps: plan.apps.iter().map(|a| a.name.clone()).collect(),
            live: live.clone(),
            started: now,
        });
        self.fresh.report = None;
        let dry = self.settings.dry_run;
        let elevated = self.elevated;
        let ctx = self.ctx.clone();
        let task = task::spawn("fresh", self.waker(), move |r| {
            let flag = r.cancel_flag();
            let report = fresh::run(
                &plan,
                dry,
                elevated,
                Arc::new(move || flag.load(std::sync::atomic::Ordering::Relaxed)),
                Arc::new(move |e| {
                    if let Ok(mut l) = live.lock() {
                        match e {
                            Event::Step(k) => {
                                l.step = Some(k);
                                l.status.clear();
                            }
                            Event::Status(s) => l.status = s,
                            Event::App { step, index, stage } => {
                                l.stages.insert((step, index), stage);
                            }
                            Event::Finished(res) => l.results.push(res),
                        }
                    }
                    ctx.request_repaint();
                }),
            );
            Ok(JobResult::FreshDone(Box::new(report)))
        });
        self.jobs.push(Job { kind: JobKind::FreshRun, task });
    }

    pub fn ask_restart(&mut self, now: f64) {
        let lines = vec![DiffLine { target: "Windows".into(), before: "running".into(), after: "restarts in 15 seconds".into(), unchanged: false, note: None, needs_admin: false }];
        let mut d = Dialog::new(DialogKind::Restart, "Restart now?".into(), "Save anything you have open first. Some changes and new runtimes only take effect after a restart.".into(), lines, now);
        d.confirm = "Restart".into();
        d.restore_point_available = false;
        self.dialog = Some(d);
    }

    pub fn start_restart(&mut self, now: f64) {
        if self.settings.dry_run {
            self.toasts.push(ToastKind::Info, "Dry run: Windows would restart now", now);
            return;
        }
        match motiontool_core::cmd::run("shutdown.exe", &["/r", "/t", "15", "/c", "MotionTool: restarting to finish setting up this PC"]) {
            Ok(o) if o.code == 0 => self.toasts.push(ToastKind::Info, "Restarting in 15 seconds (run \"shutdown /a\" to stop it)", now),
            Ok(o) => self.toasts.push(ToastKind::Error, &format!("Couldn't restart: {}", o.stderr.trim()), now),
            Err(e) => self.toasts.push(ToastKind::Error, &format!("Couldn't restart: {e}"), now),
        }
    }

    pub fn fresh_finished(&mut self, r: JobResult, now: f64) {
        match r {
            JobResult::FreshPrepared(p) => {
                self.fresh.prep = Some(Arc::from(p));
            }
            JobResult::ProfileLoaded { profile, label } => {
                self.toasts.push(ToastKind::Success, &format!("Loaded \"{}\"", profile.name), now);
                self.fresh_use(*profile, label, now);
            }
            JobResult::FreshDone(report) => {
                let kind = if report.steps.iter().any(|s| matches!(s.outcome, Outcome::Failed(_))) { ToastKind::Error } else { ToastKind::Success };
                self.toasts.push(kind, &report.headline(), now);
                self.fresh.report = Some(*report);
                self.fresh.prep = None;
                self.fresh.shown_at = now;
                self.reload_history(now);
                // The PC changed: read it again for the next review.
                self.fresh_prepare();
                self.apps.detected = None;
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------ page

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    ui::page_title(ui, &pal, "Fresh Install", "Set up a freshly installed Windows in a few clicks: runtimes, your apps, your optimisations and a clean drive.");
    if app.fresh.found.is_none() {
        app.fresh.found = Some(read_found());
    }
    // A profile dropped on the window loads straight away.
    let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
    if let Some(p) = dropped.into_iter().find(|p| p.to_string_lossy().to_lowercase().ends_with(".toml")) {
        app.fresh_load(p.display().to_string());
    }

    if app.busy(JobKind::FreshRun) || app.fresh.report.is_some() {
        running(app, ui, now);
    } else if app.fresh.profile.is_some() {
        review(app, ui, now);
    } else {
        choose(app, ui, now);
    }
}

fn status_tiles(app: &ToolApp, ui: &mut Ui, pal: &Palette) {
    ui.columns(3, |cols| {
        let tiles = [
            (Glyph::Shield, "Administrator", if app.elevated { "Yes: everything is available" } else { "No: previews only" }, if app.elevated { pal.success } else { AMBER }),
            (Glyph::Info, "This PC", app.windows_label.as_str(), pal.accent),
            (Glyph::Flask, "Mode", if app.settings.dry_run { "Dry run: previews only" } else { "Live: changes are applied" }, if app.settings.dry_run { pal.accent } else { pal.muted }),
        ];
        for (i, (g, title, value, c)) in tiles.into_iter().enumerate() {
            let ui = &mut cols[i];
            card(ui, pal, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
                let p = ui.painter();
                p.circle_filled(pos2(r.left() + 20.0, r.center().y), 20.0, c.gamma_multiply(0.15));
                glyph(p, g, pos2(r.left() + 20.0, r.center().y), 17.0, c);
                p.text(pos2(r.left() + 52.0, r.top() + 13.0), Align2::LEFT_CENTER, title, semibold(12.0), pal.faint);
                let v = ui::one_line(ui, value, semibold(14.0), pal.text, r.width() - 56.0);
                p.galley(pos2(r.left() + 52.0, r.top() + 24.0), v, pal.text);
            });
        }
    });
}

/// A clickable card: icon, title, text, and a right-hand action label.
#[allow(clippy::too_many_arguments)]
fn choice_card(ui: &mut Ui, pal: &Palette, id: Id, icon: Glyph, color: Color32, title: &str, text: &str, action: &str, appear: f32, enabled: bool) -> bool {
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, 64.0), Sense::hover());
    let r = r.translate(vec2(0.0, 6.0 * (1.0 - appear))).shrink2(vec2(0.0, 3.0));
    let resp = ui.interact(r, id, if enabled { Sense::click() } else { Sense::hover() });
    let hover = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered() && enabled, 0.14);
    let p = ui.painter();
    p.rect_filled(r, corner(12.0), mix(ui::card_fill(pal), color, 0.06 * hover).gamma_multiply(appear));
    p.rect_stroke(r, corner(12.0), Stroke::new(1.0, mix(pal.border, color, 0.5 * hover).gamma_multiply(appear)), egui::StrokeKind::Inside);
    let c = pos2(r.left() + 30.0, r.center().y);
    p.circle_filled(c, 18.0, color.gamma_multiply(0.15 * appear));
    glyph(p, icon, c, 15.0, color.gamma_multiply(appear));
    let tw = r.width() - 60.0 - 140.0;
    let t = ui::one_line(ui, title, semibold(14.0), pal.text, tw);
    p.galley(pos2(r.left() + 60.0, r.top() + 13.0), t, pal.text.gamma_multiply(appear));
    let d = ui::one_line(ui, text, regular(12.5), pal.muted, tw);
    p.galley(pos2(r.left() + 60.0, r.top() + 33.0), d, pal.muted.gamma_multiply(appear));
    let ac = if enabled { mix(pal.muted, color, hover) } else { pal.faint };
    p.text(pos2(r.right() - 34.0, r.center().y), Align2::RIGHT_CENTER, action, semibold(12.5), ac.gamma_multiply(appear));
    glyph(p, Glyph::Chevron, pos2(r.right() - 18.0 + 3.0 * hover, r.center().y), 11.0, ac.gamma_multiply(appear));
    if resp.hovered() && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.clicked() && enabled
}

fn appear_at(app: &ToolApp, ui: &Ui, now: f64, i: usize) -> f32 {
    let reduced = app.reduced();
    let since = app.route_since.max(app.fresh.shown_at);
    let a = motion_ui::anim::ease_out_cubic(motion_ui::anim::progress(now, since + 0.04 * i.min(12) as f64, 0.38, reduced));
    if a < 1.0 {
        ui.ctx().request_repaint();
    }
    a
}

fn choose(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    status_tiles(app, ui, &pal);
    let loading = app.busy(JobKind::ProfileLoad);
    let mut pick: Option<(Profile, String)> = None;
    let mut load_text: Option<String> = None;
    let mut capture = false;
    let mut i = 0;

    let found = app.fresh.found.clone().unwrap_or_default();
    let (near, saved): (Vec<_>, Vec<_>) = found.into_iter().partition(|(_, _, near)| *near);
    if !near.is_empty() {
        section(ui, &pal, "Found next to MotionTool and on your USB stick");
        for (path, p, _) in &near {
            i += 1;
            let a = appear_at(app, ui, now, i);
            match p {
                Ok(p) => {
                    if choice_card(ui, &pal, Id::unique(("near", path)), Glyph::Rocket, pal.accent, &p.name, &path.display().to_string(), "Use this", a, !loading) {
                        pick = Some((p.clone(), path.display().to_string()));
                    }
                }
                Err(e) => {
                    choice_card(ui, &pal, Id::unique(("near-bad", path)), Glyph::Warn, pal.danger, &path.display().to_string(), e, "Can't read", a, false);
                }
            }
        }
    }

    section(ui, &pal, "Start from");
    i += 1;
    let a = appear_at(app, ui, now, i);
    if choice_card(ui, &pal, Id::unique("capture"), Glyph::Restore, pal.success, "This PC's setup", "Your installed apps, applied tweaks, power plan and DNS: save it before you reinstall", "Capture", a, !loading) {
        capture = true;
    }
    let tcat = tweaks::Catalogue::builtin();
    for s in profile::starters(&tcat) {
        i += 1;
        let a = appear_at(app, ui, now, i);
        let n = s.tweak_ids(&tcat).len();
        let text = format!("{} · then add your apps", format::count(n, "tweak", "tweaks"));
        if choice_card(ui, &pal, Id::unique(("starter", &s.name)), Glyph::Bolt, pal.accent, &s.name, &text, "Start", a, !loading) {
            pick = Some((s.clone(), format!("Starting point: {}", s.name)));
        }
    }
    i += 1;
    let a = appear_at(app, ui, now, i);
    if choice_card(ui, &pal, Id::unique("blank"), Glyph::Package, pal.muted, "Just runtimes and a clean", "Visual C++, DirectX, .NET and WebView2 where missing, then the Recommended clean", "Start", a, !loading) {
        let p = Profile { name: "Runtimes and clean".into(), ..Default::default() };
        pick = Some((p, "Starting point".into()));
    }

    section(ui, &pal, "Load a profile");
    card(ui, &pal, |ui| {
        para(ui, "A file path, a GitHub gist link, or gist:<id>. You can also drop a .motiontool.toml file onto this window.", 12.5, pal.muted);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let w = ui.available_width() - 120.0;
            egui::Frame::new()
                .fill(pal.text.gamma_multiply(0.05))
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(corner(8.0))
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut app.fresh.source_text).hint_text("https://gist.github.com/you/… or E:\\gaming.motiontool.toml").frame(egui::Frame::NONE).desired_width(w - 22.0).font(regular(13.0)));
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !app.fresh.source_text.trim().is_empty() {
                        load_text = Some(app.fresh.source_text.trim().to_string());
                    }
                });
            let label = if loading { "Loading…" } else { "Load" };
            if button(ui, &pal, label, Kind::Primary, !loading && !app.fresh.source_text.trim().is_empty()).clicked() {
                load_text = Some(app.fresh.source_text.trim().to_string());
            }
        });
        if loading {
            if let Some(j) = app.jobs.iter().find(|j| j.kind == JobKind::ProfileLoad) {
                ui.add_space(6.0);
                ui.label(egui::RichText::new(&j.task.label).font(regular(12.0)).color(pal.muted));
            }
        }
    });

    if !saved.is_empty() {
        section(ui, &pal, "Saved profiles");
        for (path, p, _) in &saved {
            i += 1;
            let a = appear_at(app, ui, now, i);
            if let Ok(p) = p {
                let when = if p.created.is_empty() { String::new() } else { format!(" · {}", p.created) };
                let text = format!("{}, {}{when}", format::count(p.apps.install.len() + p.apps.custom.len(), "app", "apps"), format::count(p.tweak_ids(&tcat).len(), "tweak", "tweaks"));
                if choice_card(ui, &pal, Id::unique(("saved", path)), Glyph::Folder, pal.accent, &p.name, &text, "Use this", a, !loading) {
                    pick = Some((p.clone(), path.display().to_string()));
                }
            }
        }
    }

    if let Some((p, label)) = pick {
        app.fresh_use(p, label, now);
    }
    if let Some(t) = load_text {
        app.fresh_load(t);
    }
    if capture {
        app.fresh_capture();
    }
}

// ------------------------------------------------------------ review

fn review(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let tcat = tweaks::Catalogue::builtin();
    let ctx = ui.ctx().clone();

    // Header: the profile's name, where it came from, save/export.
    let mut save: Option<Option<PathBuf>> = None;
    let mut gist = false;
    let mut change = false;
    let usb = profile::removable_roots();
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 420.0).max(220.0));
                ui.label(egui::RichText::new("PROFILE").font(semibold(11.0)).color(pal.faint));
                if let Some(p) = app.fresh.profile.as_mut() {
                    ui.add(egui::TextEdit::singleline(&mut p.name).frame(egui::Frame::NONE).font(semibold(20.0)).text_color(pal.text).desired_width(ui.available_width()));
                }
                ui.label(egui::RichText::new(&app.fresh.source_label).font(regular(12.0)).color(pal.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if button(ui, &pal, "Change", Kind::Ghost, true).clicked() {
                    change = true;
                }
                if button(ui, &pal, "Copy for a gist", Kind::Secondary, true).on_hover_text("Copies the profile and opens gist.github.com").clicked() {
                    gist = true;
                }
                if let Some(root) = usb.first() {
                    if button(ui, &pal, &format!("Save to USB ({})", root.display().to_string().trim_end_matches('\\')), Kind::Secondary, true).clicked() {
                        save = Some(Some(root.clone()));
                    }
                }
                if button_icon(ui, &pal, Some(Glyph::Folder), "Save", Kind::Secondary, true).clicked() {
                    save = Some(None);
                }
            });
        });
    });

    let Some(prep) = app.fresh.prep.clone() else {
        ui.add_space(14.0);
        let label = app.jobs.iter().find(|j| j.kind == JobKind::FreshPrepare).map(|j| j.task.label.clone()).unwrap_or_else(|| "Checking this PC…".into());
        card(ui, &pal, |ui| {
            ui.label(egui::RichText::new(label).font(regular(13.0)).color(pal.muted));
            ui.add_space(10.0);
            for k in 0..5 {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
                ui::skeleton(ui.painter(), Rect::from_min_size(r.min + vec2(0.0, 6.0), vec2(r.width() * (0.9 - 0.08 * k as f32), 30.0)), &pal, now, reduced);
            }
        });
        apply_header(app, save, gist, change, &ctx, now);
        return;
    };

    let effective = app.fresh.effective(&tcat).unwrap_or_default();
    let plan = Plan::new(&effective, &prep, &tcat);
    let clean_ids: Vec<String> = prep.clean_rules.iter().map(|r| r.id.clone()).collect();
    let problems = profile::check(app.fresh.profile.as_ref().unwrap_or(&effective), &prep.apps, &tcat, &clean_ids);
    if !problems.is_empty() {
        ui.add_space(12.0);
        let warn = problems.iter().any(|p| p.severity == Severity::Warning);
        let text = problems.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join(" · ");
        ui::banner(ui, &pal, Glyph::Warn, if warn { pal.danger } else { AMBER }, if warn { "Read this first" } else { "Some items will be skipped" }, &text, None);
    }

    section(ui, &pal, "What will happen");
    let mut toggles: Vec<(StepKind, bool)> = Vec::new();
    let mut flip_open: Option<StepKind> = None;
    let steps = effective.steps.clone();
    let open = app.fresh.open.clone();
    let mut rows: Vec<(StepKind, &str, String, Option<bool>)> = vec![
        (StepKind::RestorePoint, "Create a restore point", if steps.restore_point { "A safety net first. If it can't be made, nothing else runs.".into() } else { "Off: no safety net".into() }, Some(steps.restore_point)),
        (
            StepKind::Runtimes,
            "Install runtimes",
            if steps.runtimes { format!("{} missing of {} · Visual C++, DirectX, .NET, WebView2", plan.runtimes.len(), fresh::RUNTIMES.len()) } else { "Off".into() },
            Some(steps.runtimes),
        ),
        (
            StepKind::Apps,
            "Install your apps",
            if steps.apps { format!("{} to install · {} already installed", plan.apps.len(), plan.already.len()) } else { "Off".into() },
            Some(steps.apps),
        ),
        (
            StepKind::Optimise,
            "Apply your optimisations",
            if steps.optimise { format!("{} to change · {} already set", format::count(plan.optimise_count(), "item", "items"), plan.already_tweaks.len()) } else { "Off".into() },
            Some(steps.optimise),
        ),
        (
            StepKind::Clean,
            "Run a Safe clean",
            if steps.clean { format::count(plan.clean.as_ref().map_or(0, |c| c.len()), "cleaner item", "cleaner items") } else { "Off".into() },
            Some(steps.clean),
        ),
    ];
    // The driver step sits between runtimes and apps; it isn't part of the run.
    rows.insert(2, (StepKind::RestorePoint, "Graphics driver", String::new(), None));

    card(ui, &pal, |ui| {
        for (n, (kind, title, summary, on)) in rows.iter().enumerate() {
            let a = appear_at(app, ui, now, n);
            let is_gpu = on.is_none();
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::hover());
            let p = ui.painter().clone();
            let c = pos2(r.left() + 18.0 - 10.0 * (1.0 - a), r.center().y);
            if n + 1 < rows.len() {
                p.vline(c.x, (c.y + 16.0)..=(r.bottom() + 6.0), Stroke::new(2.0, pal.border.gamma_multiply(a)));
            }
            let lit = on.unwrap_or(true);
            let dot = if lit { pal.accent } else { mix(pal.surface, pal.text, 0.12) };
            p.circle_filled(c, 15.0, dot.gamma_multiply(a));
            p.text(c, Align2::CENTER_CENTER, (n + 1).to_string(), semibold(13.0), if lit { pal.on_accent } else { pal.muted });
            p.text(pos2(r.left() + 48.0, r.top() + 17.0), Align2::LEFT_CENTER, *title, semibold(14.5), pal.text.gamma_multiply(if lit { a } else { 0.6 * a }));
            if is_gpu {
                let need = prep.gpus.iter().filter(|g| g.needs_attention()).count();
                let text = match (prep.gpus.len(), need) {
                    (0, _) => "No graphics card reported".to_string(),
                    (_, 0) => format!("{}: driver installed. Open the maker's page to update.", prep.gpus.iter().map(|g| g.name.clone()).collect::<Vec<_>>().join(", ")),
                    _ => format!("{} without a driver: get it from the maker's page", format::count(need, "card", "cards")),
                };
                p.text(pos2(r.left() + 48.0, r.top() + 38.0), Align2::LEFT_CENTER, text, regular(12.5), if need > 0 { AMBER } else { pal.muted.gamma_multiply(a) });
            } else {
                p.text(pos2(r.left() + 48.0, r.top() + 38.0), Align2::LEFT_CENTER, summary, regular(12.5), pal.muted.gamma_multiply(a));
            }
            let right = r.right();
            if let Some(on) = on {
                let sw = Rect::from_center_size(pos2(right - 22.0, r.center().y), vec2(44.0, 24.0));
                if switch(ui, &pal, sw, Id::unique(("fresh-sw", n)), *on, reduced) {
                    toggles.push((*kind, !on));
                }
                if *kind != StepKind::RestorePoint && *on {
                    let cr = Rect::from_center_size(pos2(right - 70.0, r.center().y), vec2(28.0, 28.0));
                    let resp = ui.interact(cr, Id::unique(("fresh-open", n)), Sense::click());
                    let t = ui.ctx().animate_bool_with_time(Id::unique(("fresh-open-t", n)), open.contains(kind), 0.2);
                    // A chevron that turns to point down when open.
                    let col = if resp.hovered() { pal.text } else { pal.muted };
                    let s = 5.0;
                    let ang = t * std::f32::consts::FRAC_PI_2;
                    let rot = |v: egui::Vec2| vec2(v.x * ang.cos() - v.y * ang.sin(), v.x * ang.sin() + v.y * ang.cos());
                    let cc = cr.center();
                    p.line_segment([cc + rot(vec2(-s * 0.5, -s)), cc + rot(vec2(s * 0.5, 0.0))], Stroke::new(1.6, col));
                    p.line_segment([cc + rot(vec2(s * 0.5, 0.0)), cc + rot(vec2(-s * 0.5, s))], Stroke::new(1.6, col));
                    if resp.clicked() {
                        flip_open = Some(*kind);
                    }
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                }
            } else {
                // Driver pages, one button per vendor that needs one.
                let mut vendors: Vec<gpu::Vendor> = prep.gpus.iter().map(|g| g.vendor).filter(|v| v.driver_page().is_some()).collect();
                vendors.dedup();
                let mut x = right;
                for v in vendors.iter().rev() {
                    let label = format!("{} driver page", v.name());
                    let w = ui::text_width(ui, &label, semibold(13.0)) + 32.0;
                    let br = Rect::from_min_size(pos2(x - w, r.center().y - 15.0), vec2(w, 30.0));
                    let urgent = prep.gpus.iter().any(|g| g.vendor == *v && g.needs_attention());
                    if ui.put(br, |ui: &mut Ui| button(ui, &pal, &label, if urgent { Kind::Primary } else { Kind::Secondary }, true)).on_hover_text(v.page_label()).clicked() {
                        if let Err(e) = gpu::open_driver_page(*v) {
                            app.toasts.push(ToastKind::Error, &e.to_string(), now);
                        }
                    }
                    x -= w + 8.0;
                }
            }
            if !is_gpu && open.contains(kind) && on.unwrap_or(false) {
                details(app, ui, *kind, &plan, &prep, &tcat, now);
            }
        }
        // Last: the summary.
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
        let p = ui.painter();
        let c = pos2(r.left() + 18.0, r.center().y);
        p.circle_filled(c, 15.0, pal.success.gamma_multiply(0.8));
        glyph(p, Glyph::Check, c, 13.0, Color32::WHITE);
        p.text(pos2(r.left() + 48.0, r.top() + 16.0), Align2::LEFT_CENTER, "Summary and restart", semibold(14.5), pal.text);
        p.text(pos2(r.left() + 48.0, r.top() + 36.0), Align2::LEFT_CENTER, "What changed, what was freed, and a restart prompt when something needs it.", regular(12.5), pal.muted);
    });

    // Go.
    ui.add_space(14.0);
    let nothing = plan.steps().is_empty();
    let blocked = !app.elevated && !app.settings.dry_run;
    let mut go = false;
    let mut admin = false;
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 260.0).max(200.0));
                let head = if nothing {
                    "Nothing to do: this PC already matches the profile".to_string()
                } else {
                    let mut parts = Vec::new();
                    if !plan.runtimes.is_empty() {
                        parts.push(format::count(plan.runtimes.len(), "runtime", "runtimes"));
                    }
                    if !plan.apps.is_empty() {
                        parts.push(format::count(plan.apps.len(), "app", "apps"));
                    }
                    if plan.optimise_count() > 0 {
                        parts.push(format::count(plan.optimise_count(), "setting", "settings"));
                    }
                    if plan.clean.as_ref().is_some_and(|c| !c.is_empty()) {
                        parts.push("a clean".into());
                    }
                    format!("Ready: {}", parts.join(", "))
                };
                ui.label(egui::RichText::new(head).font(semibold(15.0)).color(pal.text));
                let sub = if app.settings.dry_run {
                    "Dry run is on: this rehearses every step and changes nothing."
                } else if blocked {
                    "Setting up needs admin rights."
                } else {
                    "Installs can take a while. You can keep using the PC."
                };
                para(ui, sub, 12.5, if blocked { AMBER } else { pal.muted });
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if blocked {
                    if button_icon(ui, &pal, Some(Glyph::Shield), "Restart as admin", Kind::Primary, true).clicked() {
                        admin = true;
                    }
                } else {
                    let label = if app.settings.dry_run { "Rehearse setup" } else { "Run setup" };
                    if button_icon(ui, &pal, Some(Glyph::Rocket), label, Kind::Primary, !nothing).clicked() {
                        go = true;
                    }
                }
            });
        });
    });

    for (k, v) in toggles {
        if let Some(p) = app.fresh.profile.as_mut() {
            match k {
                StepKind::RestorePoint => p.steps.restore_point = v,
                StepKind::Runtimes => p.steps.runtimes = v,
                StepKind::Apps => p.steps.apps = v,
                StepKind::Optimise => p.steps.optimise = v,
                StepKind::Clean => p.steps.clean = v,
            }
        }
    }
    if let Some(k) = flip_open {
        if !app.fresh.open.remove(&k) {
            app.fresh.open.insert(k);
        }
    }
    if go {
        app.ask_fresh_run(now);
    }
    if admin {
        app.relaunch_as_admin(now);
    }
    apply_header(app, save, gist, change, &ctx, now);
}

fn apply_header(app: &mut ToolApp, save: Option<Option<PathBuf>>, gist: bool, change: bool, ctx: &egui::Context, now: f64) {
    if let Some(to) = save {
        app.fresh_save(to, now);
    }
    if gist {
        app.fresh_copy_for_gist(ctx, now);
    }
    if change {
        app.fresh.profile = None;
        app.fresh.found = None;
        app.fresh.shown_at = now;
    }
}

/// One checkable line in a step's details.
#[allow(clippy::too_many_arguments)]
fn check_line(ui: &mut Ui, pal: &Palette, id: Id, on: bool, enabled: bool, name: &str, tag: Option<(&str, Color32)>, reduced: bool) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    let cb = Rect::from_center_size(pos2(r.left() + 58.0, r.center().y), vec2(16.0, 16.0));
    let mut clicked = false;
    if enabled {
        clicked = checkbox_at(ui, pal, cb, id, on, reduced);
    } else {
        glyph(ui.painter(), Glyph::Check, cb.center(), 11.0, pal.success);
    }
    let p = ui.painter();
    let g = ui::one_line(ui, name, regular(13.0), if on || !enabled { pal.text } else { pal.muted }, r.width() - 260.0);
    let w = g.size().x;
    p.galley(pos2(r.left() + 76.0, r.center().y - 8.0), g, pal.text);
    if let Some((t, c)) = tag {
        pill(ui, p, pos2(r.left() + 86.0 + w, r.center().y), t, c, pal);
    }
    clicked
}

fn details(app: &mut ToolApp, ui: &mut Ui, kind: StepKind, plan: &Plan, prep: &Prepared, tcat: &tweaks::Catalogue, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let t = ui.ctx().animate_bool_with_time(Id::unique(("fresh-det", kind as u8)), true, 0.25);
    let _ = now;
    ui.scope(|ui| {
        ui.set_opacity(motion_ui::anim::ease_out_cubic(t));
        match kind {
            StepKind::Runtimes => {
                let Some(p) = app.fresh.profile.as_mut() else { return };
                for (id, name, _) in fresh::RUNTIMES {
                    let have = prep.installed_runtimes.contains(*id);
                    let on = !p.runtimes.skip.iter().any(|s| s == id);
                    let tag = have.then_some(("installed", pal.success));
                    if check_line(ui, &pal, Id::unique(("rt", *id)), on, !have, name, tag, reduced) {
                        if on {
                            p.runtimes.skip.push(id.to_string());
                        } else {
                            p.runtimes.skip.retain(|s| s != id);
                        }
                    }
                }
            }
            StepKind::Apps => {
                let Some(p) = app.fresh.profile.clone() else { return };
                let all = p.app_entries(&prep.apps);
                if all.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(48.0);
                        para(ui, "No apps in this profile yet. Add a bundle or the apps you ticked on the Apps page.", 12.5, pal.muted);
                    });
                }
                for a in &all {
                    let have = prep.installed_apps.contains(&a.id);
                    let on = !app.fresh.off_apps.contains(&a.id);
                    let tag = if have { Some(("installed", pal.success)) } else if a.custom { Some(("your own", pal.accent)) } else { None };
                    if check_line(ui, &pal, Id::unique(("app", &a.id)), on, !have, &a.name, tag, reduced) && !app.fresh.off_apps.remove(&a.id) {
                        app.fresh.off_apps.insert(a.id.clone());
                    }
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(48.0);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let mut add: Vec<String> = Vec::new();
                    for b in &prep.apps.bundles {
                        if button(ui, &pal, &format!("+ {}", b.name), Kind::Secondary, true).clicked() {
                            add.extend(b.apps.iter().cloned());
                        }
                    }
                    let ticked: Vec<String> = app.apps.selected.iter().cloned().collect();
                    if !ticked.is_empty() && button(ui, &pal, &format!("+ Ticked on the Apps page ({})", ticked.len()), Kind::Secondary, true).clicked() {
                        add.extend(ticked);
                    }
                    if button(ui, &pal, "Pick on the Apps page", Kind::Ghost, true).clicked() {
                        app.go(Route::Apps, now);
                    }
                    if let Some(p) = app.fresh.profile.as_mut() {
                        for id in add {
                            app.fresh.off_apps.remove(&id);
                            if prep.apps.get(&id).is_some() && !p.apps.install.contains(&id) {
                                p.apps.install.push(id);
                            }
                        }
                    }
                });
            }
            StepKind::Optimise => {
                let Some(p) = app.fresh.profile.clone() else { return };
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(48.0);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(egui::RichText::new("Start from").font(semibold(12.0)).color(pal.faint));
                    for pr in &tcat.presets {
                        let on = p.optimise.preset.as_deref() == Some(pr.id.as_str());
                        if button(ui, &pal, &pr.name, if on { Kind::Primary } else { Kind::Secondary }, true).on_hover_text(&pr.description).clicked() {
                            if let Some(pm) = app.fresh.profile.as_mut() {
                                pm.optimise.preset = Some(pr.id.clone());
                                pm.optimise.tweaks.clear();
                            }
                            app.fresh.off_opt.retain(|k| matches!(k.as_str(), "power" | "dns" | "services"));
                        }
                    }
                });
                ui.add_space(4.0);
                for id in p.tweak_ids(tcat) {
                    let Some(tw) = tcat.get(&id) else { continue };
                    let applied = prep.applied_tweaks.contains(&id);
                    let on = !app.fresh.off_opt.contains(&id);
                    let tag = if applied { Some(("already set", pal.success)) } else if tw.reduces_security { Some(("lowers security", pal.danger)) } else { None };
                    if check_line(ui, &pal, Id::unique(("tw", &id)), on, !applied, &tw.name, tag, reduced) && !app.fresh.off_opt.remove(&id) {
                        app.fresh.off_opt.insert(id.clone());
                    }
                }
                let extras = [
                    ("power", p.optimise.power.as_ref().map(|x| format!("Power plan: {x}"))),
                    ("dns", p.optimise.dns.as_ref().map(|x| format!("DNS: {}", motiontool_core::dns::provider(x).map(|pr| pr.name).unwrap_or(x)))),
                    ("services", (p.optimise.services == "recommended").then(|| "Services: the recommendations".to_string())),
                ];
                for (key, label) in extras {
                    let Some(label) = label else { continue };
                    let already = plan.already_tweaks.iter().any(|a| a.to_lowercase().starts_with(key));
                    let on = !app.fresh.off_opt.contains(key);
                    let tag = already.then_some(("already set", pal.success));
                    if check_line(ui, &pal, Id::unique(("opt", key)), on, !already, &label, tag, reduced) && !app.fresh.off_opt.remove(key) {
                        app.fresh.off_opt.insert(key.to_string());
                    }
                }
            }
            StepKind::Clean => {
                let Some(p) = app.fresh.profile.as_mut() else { return };
                let current: Vec<String> = plan.clean.clone().unwrap_or_default();
                let mut next = current.clone();
                for r in &prep.clean_rules {
                    let on = current.contains(&r.id);
                    let tag = if r.needs_admin && !app.elevated { Some(("needs admin", AMBER)) } else if r.private_data { Some(("private data", pal.danger)) } else { None };
                    if check_line(ui, &pal, Id::unique(("cl", &r.id)), on, true, &r.name, tag, reduced) {
                        if on {
                            next.retain(|x| x != &r.id);
                        } else {
                            next.push(r.id.clone());
                        }
                    }
                }
                if next != current {
                    p.clean.items = Some(next);
                }
            }
            StepKind::RestorePoint => {}
        }
    });
    ui.add_space(6.0);
}

// ------------------------------------------------------------ running and summary

fn stage_tag(s: &Stage, pal: &Palette, dry: bool) -> (String, Color32) {
    match s {
        Stage::Queued => ("waiting".into(), pal.faint),
        Stage::Downloading(Some(f)) => (format!("downloading {:.0}%", f * 100.0), pal.accent),
        Stage::Downloading(None) | Stage::Downloaded => ("downloading".into(), pal.accent),
        Stage::Verifying => ("checking".into(), pal.accent),
        Stage::Working => ("installing".into(), pal.accent),
        Stage::Done(_) if dry => ("would install".into(), pal.success),
        Stage::Done(_) => ("done".into(), pal.success),
        Stage::Skipped(_) => ("skipped".into(), pal.muted),
        Stage::Failed(_) => ("failed".into(), pal.danger),
        Stage::Cancelled => ("cancelled".into(), pal.muted),
    }
}

fn running(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let busy = app.busy(JobKind::FreshRun);
    let Some(run) = app.fresh.run.as_ref() else {
        app.fresh.report = None;
        return;
    };
    let live = run.live.lock().map(|l| (l.step, l.status.clone(), l.results.clone(), l.stages.clone())).unwrap_or_default();
    let (current, status, results, stages) = live;
    let steps = run.steps.clone();
    let runtimes = run.runtimes.clone();
    let apps = run.apps.clone();
    let started = run.started;
    let dry = app.fresh.report.as_ref().map_or(app.settings.dry_run, |r| r.dry_run);

    // Headline.
    let mut cancel = false;
    let mut restart = false;
    let mut back = false;
    let mut history = false;
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
            let p = ui.painter();
            if busy {
                crate::ui::sidebar::spinner(p, r.center(), 16.0, pal.accent, now, reduced);
            } else {
                let failed = results.iter().any(|s| matches!(s.outcome, Outcome::Failed(_)));
                let c = if failed { AMBER } else { pal.success };
                p.circle_filled(r.center(), 22.0, c.gamma_multiply(0.18));
                glyph(p, if failed { Glyph::Warn } else { Glyph::Check }, r.center(), 18.0, c);
            }
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 300.0).max(200.0));
                let head = match (&app.fresh.report, busy) {
                    (Some(r), false) => r.headline(),
                    _ => {
                        let done = results.len();
                        format!("Setting up: step {} of {}", (done + 1).min(steps.len()), steps.len())
                    }
                };
                ui.label(egui::RichText::new(head).font(semibold(18.0)).color(pal.text));
                let sub = if busy {
                    let secs = (now - started).max(0.0) as u64;
                    format!("{} · {}:{:02}", if status.is_empty() { "Working…" } else { status.as_str() }, secs / 60, secs % 60)
                } else if app.fresh.report.as_ref().is_some_and(|r| r.restart_suggested && !r.dry_run) {
                    "Restart Windows to finish: new runtimes and some settings take effect then.".into()
                } else {
                    "Every setting change is in History and can be undone there.".into()
                };
                ui.label(egui::RichText::new(sub).font(regular(12.5)).color(pal.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if busy {
                    let stopping = app.jobs.iter().any(|j| j.kind == JobKind::FreshRun && j.task.is_cancelling());
                    if button(ui, &pal, if stopping { "Stopping…" } else { "Cancel" }, Kind::Secondary, !stopping).clicked() {
                        cancel = true;
                    }
                } else {
                    if button(ui, &pal, "Done", Kind::Secondary, true).clicked() {
                        back = true;
                    }
                    if button_icon(ui, &pal, Some(Glyph::Clock), "History", Kind::Ghost, true).clicked() {
                        history = true;
                    }
                    let suggest = app.fresh.report.as_ref().is_some_and(|r| r.restart_suggested && !r.dry_run);
                    if button_icon(ui, &pal, Some(Glyph::Power), "Restart now", if suggest { Kind::Primary } else { Kind::Secondary }, true).clicked() {
                        restart = true;
                    }
                }
            });
        });
        if busy {
            ui.add_space(10.0);
            let frac = (results.len() as f32 / steps.len().max(1) as f32).clamp(0.0, 1.0);
            crate::pages::cleaner::progress_bar(ui, &pal, "fresh-progress", Some(frac.max(0.02)), now, reduced);
        }
    });

    // Steps.
    section(ui, &pal, "Steps");
    for (i, k) in steps.iter().enumerate() {
        let res = results.iter().find(|r| r.kind == *k);
        let active = busy && current == Some(*k) && res.is_none();
        let a = appear_at(app, ui, now, i);
        let fill = if active { mix(ui::card_fill(&pal), pal.accent, 0.07) } else { ui::card_fill(&pal) };
        egui::Frame::new()
            .fill(fill.gamma_multiply(a))
            .stroke(Stroke::new(1.0, if active { mix(pal.border, pal.accent, 0.5) } else { pal.border }))
            .corner_radius(corner(12.0))
            .inner_margin(egui::Margin { left: 52, right: 16, top: 12, bottom: 12 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let top = ui.max_rect().min;
                let c = pos2(top.x - 28.0, top.y + 10.0);
                let p = ui.painter().clone();
                match res.map(|r| &r.outcome) {
                    _ if active => crate::ui::sidebar::spinner(&p, c, 9.0, pal.accent, now, reduced),
                    Some(Outcome::Done) => {
                        p.circle_filled(c, 11.0, pal.success.gamma_multiply(0.2));
                        glyph(&p, Glyph::Check, c, 11.0, pal.success);
                    }
                    Some(Outcome::Partly) => {
                        p.circle_filled(c, 11.0, AMBER.gamma_multiply(0.2));
                        glyph(&p, Glyph::Warn, c, 11.0, AMBER);
                    }
                    Some(Outcome::Failed(_)) => {
                        p.circle_filled(c, 11.0, pal.danger.gamma_multiply(0.2));
                        glyph(&p, Glyph::Close, c, 10.0, pal.danger);
                    }
                    Some(Outcome::NotRun(_)) | None => {
                        p.circle_stroke(c, 10.0, Stroke::new(1.5, pal.faint));
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(k.title()).font(semibold(14.0)).color(pal.text));
                    if let Some(r) = res {
                        ui.label(egui::RichText::new(&r.headline).font(regular(13.0)).color(pal.muted));
                    } else if active && !status.is_empty() {
                        ui.label(egui::RichText::new(&status).font(regular(13.0)).color(pal.muted));
                    }
                });
                if let Some(r) = res {
                    if let Outcome::Failed(why) | Outcome::NotRun(why) = &r.outcome {
                        para(ui, why, 12.5, if matches!(r.outcome, Outcome::Failed(_)) { pal.danger } else { pal.muted });
                    }
                    for l in r.lines.iter().take(12) {
                        para(ui, l, 12.0, pal.muted);
                    }
                    if r.lines.len() > 12 {
                        para(ui, &format!("and {} more", r.lines.len() - 12), 12.0, pal.faint);
                    }
                }
                // Item by item for runtimes and apps.
                let names = match k {
                    StepKind::Runtimes => Some(&runtimes),
                    StepKind::Apps => Some(&apps),
                    _ => None,
                };
                if let (Some(names), true) = (names, active || res.is_some()) {
                    if res.is_none() || names.len() <= 24 {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            for (idx, n) in names.iter().enumerate() {
                                let st = stages.get(&(*k, idx)).cloned().unwrap_or(Stage::Queued);
                                let (tag, col) = stage_tag(&st, &pal, dry);
                                let text = format!("{n} · {tag}");
                                let w = ui::text_width(ui, &text, semibold(11.0)) + 16.0;
                                let (r, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
                                pill(ui, ui.painter(), pos2(r.left(), r.center().y), &text, col, &pal);
                                if let Stage::Failed(m) | Stage::Skipped(m) | Stage::Done(m) = &st {
                                    resp.on_hover_text(m);
                                }
                            }
                        });
                    }
                }
            });
        ui.add_space(8.0);
    }

    if cancel {
        for j in &app.jobs {
            if j.kind == JobKind::FreshRun {
                j.task.cancel();
            }
        }
    }
    if restart {
        app.ask_restart(now);
    }
    if history {
        app.go(Route::History, now);
    }
    if back {
        app.fresh.report = None;
        app.fresh.run = None;
        app.fresh.shown_at = now;
    }
}

/// For error toasts from the profile loader.
pub fn load_error(e: &Error) -> String {
    format!("Couldn't load the profile: {e}")
}
