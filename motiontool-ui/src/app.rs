//! The app: pages, background jobs, dialogs and toasts.

use std::collections::HashSet;

use eframe::egui::{self, vec2, Margin, Stroke, Ui};
use motion_ui::anim;
use motiontool_core::history::{self, Action, Engine, Entry};
use motiontool_core::restore::{self, RestorePoint};
use motiontool_core::settings::{Animations, Settings};
use motiontool_core::system::WindowsSystem;
use motiontool_core::task::{self, Task};
use motiontool_core::{elevation, format, Error};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::look::Look;
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::{ToastKind, Toasts};

pub const SIDEBAR_WIDTH: f32 = 236.0;
const PAGE_SECS: f64 = 0.32;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Route {
    FreshInstall,
    Apps,
    Optimise,
    Cleaner,
    Space,
    Uninstaller,
    Startup,
    Desktop,
    History,
    Settings,
}

impl Route {
    pub const ALL: [Route; 10] = [
        Route::FreshInstall,
        Route::Apps,
        Route::Optimise,
        Route::Cleaner,
        Route::Space,
        Route::Uninstaller,
        Route::Startup,
        Route::Desktop,
        Route::History,
        Route::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Route::FreshInstall => "Fresh Install",
            Route::Apps => "Apps",
            Route::Optimise => "Optimise",
            Route::Cleaner => "Cleaner",
            Route::Space => "Space Explorer",
            Route::Uninstaller => "Uninstaller",
            Route::Startup => "Startup",
            Route::Desktop => "Desktop",
            Route::History => "History",
            Route::Settings => "Settings",
        }
    }

    pub fn glyph(self) -> crate::ui::Glyph {
        use crate::ui::Glyph;
        match self {
            Route::FreshInstall => Glyph::Rocket,
            Route::Apps => Glyph::Package,
            Route::Optimise => Glyph::Bolt,
            Route::Cleaner => Glyph::Broom,
            Route::Space => Glyph::Treemap,
            Route::Uninstaller => Glyph::Trash,
            Route::Startup => Glyph::Power,
            Route::Desktop => Glyph::Desktop,
            Route::History => Glyph::Clock,
            Route::Settings => Glyph::Gear,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Route::FreshInstall => "fresh",
            Route::Apps => "apps",
            Route::Optimise => "optimise",
            Route::Cleaner => "cleaner",
            Route::Space => "space",
            Route::Uninstaller => "uninstaller",
            Route::Startup => "startup",
            Route::Desktop => "desktop",
            Route::History => "history",
            Route::Settings => "settings",
        }
    }

    pub fn from_slug(s: &str) -> Option<Route> {
        Route::ALL.into_iter().find(|r| r.slug() == s)
    }
}

/// What a background job hands back.
pub enum JobResult {
    RestoreCreated(String),
    RestorePoints(Vec<RestorePoint>),
    ProtectionOn,
    Applied { title: String, changed: usize, dry_run: bool },
    Undone { outcome: history::UndoOutcome, dry_run: bool },
    AppsDetected { detected: motiontool_core::apps::Detected, winget: Option<String> },
    AppsDone { op: motiontool_core::apps::Op, summary: motiontool_core::apps::Summary, dry_run: bool },
    WingetShow(motiontool_core::apps::winget::ShowInfo),
    WingetRepaired(String),
    TweakStates { states: std::collections::HashMap<String, motiontool_core::tweaks::State>, undoable: std::collections::HashMap<String, u64> },
    TweaksApplied(crate::pages::optimise::TweakRun),
    ExplorerRestarted { dry_run: bool },
    PowerPlans(Vec<motiontool_core::power::Scheme>),
    PowerChanged(String),
    Adapters(Vec<motiontool_core::dns::Adapter>),
    DnsTested(Vec<motiontool_core::dns::Latency>),
    BenchDone(motiontool_core::bench::Run),
    FixDone { name: String, log: Vec<String>, dry_run: bool },
    SpaceScanned(Box<motiontool_core::space::Tree>),
    SpaceDupes { under: motiontool_core::space::Id, groups: Vec<motiontool_core::space::dupes::Group> },
    SpaceRemoved { removed: Vec<std::path::PathBuf>, bytes: u64, items: usize, failed: Vec<String>, permanent: bool, dry_run: bool },
    SpaceMoved { moved: Vec<std::path::PathBuf>, failed: Vec<String>, dest: std::path::PathBuf, dry_run: bool },
    CleanScanned { rules: Vec<motiontool_core::cleaner::Rule>, found: std::collections::HashMap<String, motiontool_core::cleaner::Found>, running: HashSet<String> },
    Cleaned { results: Vec<motiontool_core::cleaner::Cleaned>, dry_run: bool },
    DismAnalysed(motiontool_core::cleaner::StoreAnalysis),
    AppsListed { apps: Vec<motiontool_core::uninstall::App>, icons: std::collections::HashMap<String, motiontool_core::shellicon::Rgba> },
    Uninstalled { outcomes: Vec<(String, motiontool_core::uninstall::run::Outcome)>, leftovers: Vec<(String, Vec<motiontool_core::uninstall::leftovers::Leftover>)>, dry_run: bool },
    LeftoversRemoved(motiontool_core::uninstall::leftovers::Removed),
    StartupListed { entries: Vec<motiontool_core::startup::Entry>, services: Vec<(motiontool_core::startup::ServiceAdvice, motiontool_core::system::StartType)>, icons: std::collections::HashMap<String, motiontool_core::shellicon::Rgba> },
    FreshPrepared(Box<motiontool_core::fresh::Prepared>),
    ProfileLoaded { profile: Box<motiontool_core::profile::Profile>, label: String },
    FreshDone(Box<motiontool_core::fresh::Report>),
    DesktopRead(Box<crate::pages::desktop::Read>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobKind {
    CreateRestore,
    ListRestore,
    EnableProtection,
    Apply,
    Undo,
    DetectApps,
    Apps,
    WingetCheck,
    WingetRepair,
    TweakStates,
    Tweaks,
    RestartExplorer,
    PowerList,
    PowerChange,
    Adapters,
    DnsTest,
    Bench,
    Fix,
    SpaceScan,
    SpaceDupes,
    SpaceRemove,
    SpaceMove,
    CleanScan,
    Clean,
    DismAnalyse,
    UninstallList,
    Uninstall,
    Leftovers,
    StartupList,
    FreshPrepare,
    ProfileLoad,
    FreshRun,
    DesktopRead,
}

pub struct Job {
    pub kind: JobKind,
    pub task: Task<JobResult>,
}

#[derive(Default)]
pub struct HistoryView {
    pub entries: Vec<Entry>,
    pub selected: HashSet<u64>,
    pub expanded: HashSet<u64>,
    pub error: Option<String>,
    pub loaded_at: f64,
}

#[derive(Default)]
pub struct RestoreView {
    pub points: Option<Vec<RestorePoint>>,
    pub error: Option<String>,
    /// System Protection is off (found when creating failed).
    pub protection_off: bool,
}

pub struct ToolApp {
    pub ctx: egui::Context,
    pub settings: Settings,
    pub look: Look,
    pub brand: egui::TextureHandle,
    pub route: Route,
    pub route_since: f64,
    pub elevated: bool,
    pub toasts: Toasts,
    pub dialog: Option<Dialog>,
    pub jobs: Vec<Job>,
    pub history: HistoryView,
    pub restore: RestoreView,
    pub apps: crate::pages::apps::AppsView,
    pub optimise: crate::pages::optimise::OptimiseView,
    pub space: crate::pages::space::SpaceView,
    pub cleaner: crate::pages::cleaner::CleanerView,
    pub uninstaller: crate::pages::uninstaller::UninstallView,
    pub startup: crate::pages::startup::StartupView,
    pub fresh: crate::pages::fresh::FreshView,
    pub desktop: crate::pages::desktop::DesktopView,
    pub windows_label: String,
    #[cfg(feature = "testhook")]
    pub test: crate::testhook::TestState,
}

impl ToolApp {
    pub fn new(cc: &eframe::CreationContext<'_>, declined_admin: bool, start_page: Option<Route>, start_profile: Option<String>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let mut hwnd = 0;
        if let Ok(handle) = cc.window_handle() {
            if let RawWindowHandle::Win32(h) = handle.as_raw() {
                hwnd = h.hwnd.get();
            }
        }
        motion_ui::style::install_fonts(&ctx);
        let mut settings = Settings::load();
        if let Ok(theme) = std::env::var("MOTIONTOOL_TEST_THEME") {
            settings.theme = theme;
            settings.follow_suite = false;
        }
        let look = Look::new(&ctx, hwnd, &mut settings);
        let mut app = ToolApp {
            brand: crate::brand::texture(&ctx),
            ctx,
            settings,
            look,
            route: start_page.unwrap_or(Route::FreshInstall),
            route_since: -10.0,
            elevated: elevation::is_elevated(),
            toasts: Toasts::default(),
            dialog: None,
            jobs: Vec::new(),
            history: HistoryView::default(),
            restore: RestoreView::default(),
            apps: Default::default(),
            optimise: Default::default(),
            space: Default::default(),
            cleaner: Default::default(),
            uninstaller: Default::default(),
            startup: Default::default(),
            fresh: Default::default(),
            desktop: Default::default(),
            windows_label: windows_label(),
            #[cfg(feature = "testhook")]
            test: Default::default(),
        };
        if declined_admin {
            app.toasts.push(ToastKind::Info, "Running without admin: scanning works, changes need admin", 0.0);
        }
        app.reload_history(0.0);
        if let Some(src) = start_profile {
            app.route = Route::FreshInstall;
            app.fresh_load(src);
        }
        if app.elevated {
            app.start_job(JobKind::ListRestore, 0.0);
        }
        app
    }

    pub fn reduced(&self) -> bool {
        match self.settings.animations {
            Animations::Full => false,
            Animations::Reduced => true,
            Animations::Auto => !motion_ui::winprefs::animations_enabled(),
        }
    }

    pub fn go(&mut self, r: Route, now: f64) {
        if self.route != r {
            self.route = r;
            self.route_since = now;
            if r == Route::History {
                self.reload_history(now);
            }
        }
    }

    pub fn settings_changed(&mut self) {
        if !crate::test_offscreen() {
            if let Err(e) = self.settings.save() {
                tracing::warn!("couldn't save settings: {e}");
            }
        }
        if self.settings.follow_suite {
            crate::look::write_suite(&self.settings);
        }
    }

    pub fn reload_history(&mut self, now: f64) {
        let sys = WindowsSystem;
        match Engine::standard(&sys).load() {
            Ok(h) => {
                let mut entries = h.entries;
                entries.sort_by_key(|e| std::cmp::Reverse(e.id));
                let ids: HashSet<u64> = entries.iter().filter(|e| e.is_active()).map(|e| e.id).collect();
                self.history.selected.retain(|id| ids.contains(id));
                self.history.entries = entries;
                self.history.error = None;
            }
            Err(e) => self.history.error = Some(e.to_string()),
        }
        self.history.loaded_at = now;
    }

    pub fn busy(&self, kind: JobKind) -> bool {
        self.jobs.iter().any(|j| j.kind == kind)
    }

    /// Starts a job with no inputs.
    pub fn start_job(&mut self, kind: JobKind, _now: f64) {
        let dry = self.settings.dry_run;
        let wake = self.waker();
        let task = match kind {
            JobKind::CreateRestore => task::spawn("restore point", wake, move |r| {
                r.progress(None, "Creating a restore point (this can take a minute)…");
                match restore::create("Manual restore point", dry)? {
                    restore::Outcome::Created { description } => Ok(JobResult::RestoreCreated(description)),
                    restore::Outcome::WouldCreate { description } => Ok(JobResult::RestoreCreated(format!("{description} (dry run)"))),
                }
            }),
            JobKind::ListRestore => task::spawn("restore list", wake, |_| Ok(JobResult::RestorePoints(restore::list()?))),
            JobKind::EnableProtection => task::spawn("protection", wake, move |r| {
                r.progress(None, "Turning on System Protection…");
                restore::enable_protection(dry)?;
                Ok(JobResult::ProtectionOn)
            }),
            _ => return,
        };
        self.jobs.push(Job { kind, task });
    }

    pub fn waker(&self) -> impl Fn() + Send + Sync + 'static {
        let ctx = self.ctx.clone();
        move || ctx.request_repaint()
    }

    /// Applies actions as one history entry, optionally after a restore point.
    pub fn start_apply(&mut self, title: String, source: String, actions: Vec<Action>, restore_first: bool, _now: f64) {
        let dry = self.settings.dry_run;
        let task = task::spawn("apply", self.waker(), move |r| {
            let mut point = None;
            if restore_first {
                r.progress(None, "Creating a restore point first…");
                if let restore::Outcome::Created { description } = restore::create(&title, dry)? {
                    point = Some(description);
                }
            }
            r.progress(None, format!("Applying {title}…"));
            let sys = WindowsSystem;
            let eng = Engine::standard(&sys);
            let out = eng.apply(&title, &source, &actions, dry)?;
            if let (Some(id), Some(p)) = (out.entry_id, point) {
                let _ = eng.set_restore_point(id, &p);
            }
            Ok(JobResult::Applied { title, changed: out.changed, dry_run: dry })
        });
        self.jobs.push(Job { kind: JobKind::Apply, task });
    }

    pub fn start_undo(&mut self, ids: Vec<u64>, restore_first: bool, _now: f64) {
        let dry = self.settings.dry_run;
        let task = task::spawn("undo", self.waker(), move |r| {
            if restore_first {
                r.progress(None, "Creating a restore point first…");
                restore::create("Before undo", dry)?;
            }
            r.progress(None, "Putting things back…");
            let sys = WindowsSystem;
            let outcome = Engine::standard(&sys).undo(&ids, dry)?;
            Ok(JobResult::Undone { outcome, dry_run: dry })
        });
        self.jobs.push(Job { kind: JobKind::Undo, task });
    }

    /// Opens the confirm dialog for undoing `ids`, with the exact preview.
    pub fn ask_undo(&mut self, ids: Vec<u64>, now: f64) {
        if ids.is_empty() {
            return;
        }
        let sys = WindowsSystem;
        match Engine::standard(&sys).undo(&ids, true) {
            Ok(preview) => {
                let n = preview.diff.len();
                let needs_admin = preview.diff.iter().any(|d| d.needs_admin);
                let title = if ids.len() == 1 { "Undo this change?".to_string() } else { format!("Undo {} entries?", ids.len()) };
                let summary = format!("Puts back {} as they were before MotionTool changed them.", format::count(n, "setting", "settings"));
                let mut d = Dialog::new(DialogKind::Undo(ids), title, summary, preview.diff, now);
                d.confirm = "Undo".into();
                d.restore_point = self.settings.auto_restore_point && self.elevated && needs_admin;
                d.restore_point_available = self.elevated;
                d.blocked = (needs_admin && !self.elevated).then(|| "Some of these settings need admin rights to put back. Restart MotionTool as admin.".to_string());
                self.dialog = Some(d);
            }
            Err(Error::Conflict(msg)) => self.toasts.push(ToastKind::Error, &msg, now),
            Err(e) => self.toasts.push(ToastKind::Error, &format!("Couldn't prepare the undo: {e}"), now),
        }
    }

    pub fn ask_self_test(&mut self, now: f64) {
        let actions = history::self_test_actions();
        let sys = WindowsSystem;
        match Engine::standard(&sys).preview(&actions) {
            Ok(diff) => {
                let mut d = Dialog::new(
                    DialogKind::SelfTest(actions),
                    "Try the undo engine".into(),
                    "Writes two harmless values under MotionTool's own registry key (HKCU\\Software\\Motion\\MotionTool\\UndoTest). Then undo it from the list and they're gone again.".into(),
                    diff,
                    now,
                );
                d.confirm = "Apply test change".into();
                d.restore_point_available = false;
                self.dialog = Some(d);
            }
            Err(e) => self.toasts.push(ToastKind::Error, &e.to_string(), now),
        }
    }

    pub fn confirm_dialog(&mut self, now: f64) {
        let Some(d) = self.dialog.as_mut() else { return };
        d.close(now);
        let restore_first = d.restore_point && d.restore_point_available;
        match d.kind.clone() {
            DialogKind::Undo(ids) => self.start_undo(ids, restore_first, now),
            DialogKind::SelfTest(actions) => self.start_apply("Undo engine test".into(), "selftest".into(), actions, false, now),
            DialogKind::EnableProtection => self.start_job(JobKind::EnableProtection, now),
            DialogKind::Apps { op, ids } => self.start_apps(op, ids, restore_first, now),
            DialogKind::Tweaks(ids) => self.start_tweaks(ids, restore_first, now),
            DialogKind::Settings { title, source, actions } => self.start_apply(title, source, actions, restore_first, now),
            DialogKind::Fix(id) => self.start_fix(id, restore_first),
            DialogKind::SpaceRemove { paths, permanent } => self.start_space_remove(paths, permanent),
            DialogKind::SpaceMove { paths, dest } => self.start_space_move(paths, dest),
            DialogKind::Clean(ids) => self.start_clean(ids),
            DialogKind::Uninstall { ids, quiet } => self.start_uninstall(ids, quiet, restore_first),
            DialogKind::RemoveLeftovers => self.start_remove_leftovers(),
            DialogKind::FreshRun => self.start_fresh_run(now),
            DialogKind::Restart => self.start_restart(now),
        }
    }

    pub fn relaunch_as_admin(&mut self, now: f64) {
        let mut args: Vec<String> = vec!["--wait-instance".into(), "--page".into(), self.route.slug().into()];
        if crate::test_offscreen() {
            args.push("--no-elevate".into());
        }
        // Keep the profile being reviewed (with its unticked items) across the restart.
        if self.route == Route::FreshInstall {
            let tcat = motiontool_core::tweaks::Catalogue::builtin();
            if let Some(p) = self.fresh.effective(&tcat) {
                let path = std::env::temp_dir().join("MotionTool-relaunch.motiontool.toml");
                if p.save(&path).is_ok() {
                    args.push("--profile".into());
                    args.push(path.to_string_lossy().into_owned());
                }
            }
        }
        match elevation::relaunch_elevated(&args) {
            elevation::Relaunch::Started => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            elevation::Relaunch::Declined => self.toasts.push(ToastKind::Info, "Still running without admin", now),
            elevation::Relaunch::Failed(e) => self.toasts.push(ToastKind::Error, &format!("Couldn't restart as admin: {e}"), now),
        }
    }

    /// Takes in finished jobs: toasts with a summary, refreshed lists.
    fn drain_jobs(&mut self, now: f64) {
        let mut done = Vec::new();
        for (i, j) in self.jobs.iter_mut().enumerate() {
            if let Some(r) = j.task.poll() {
                done.push((i, j.kind, r));
            }
        }
        for (i, kind, result) in done.into_iter().rev() {
            self.jobs.remove(i);
            match (kind, result) {
                (_, Ok(JobResult::RestoreCreated(desc))) => {
                    self.restore.protection_off = false;
                    self.toasts.push(ToastKind::Success, &format!("Restore point created: {desc}"), now);
                    if self.elevated {
                        self.start_job(JobKind::ListRestore, now);
                    }
                }
                (_, Ok(JobResult::RestorePoints(p))) => {
                    self.restore.points = Some(p);
                    self.restore.error = None;
                }
                (_, Ok(JobResult::ProtectionOn)) => {
                    self.restore.protection_off = false;
                    let dry = if self.settings.dry_run { " (dry run: nothing changed)" } else { "" };
                    self.toasts.push(ToastKind::Success, &format!("System Protection is on for {}{dry}", restore::system_drive()), now);
                }
                (_, Ok(JobResult::Applied { title, changed, dry_run })) => {
                    let what = format::count(changed, "change", "changes");
                    let text = match (dry_run, changed) {
                        (_, 0) => format!("{title}: already set, nothing to change"),
                        (true, _) => format!("Dry run: {title} would make {what}"),
                        (false, _) => format!("Applied {title} ({what})"),
                    };
                    self.toasts.push(ToastKind::Success, &text, now);
                    self.reload_history(now);
                    self.refresh_optimise_extras();
                    self.refresh_startup();
                    self.after_desktop_change(dry_run, now);
                }
                (_, Ok(JobResult::Undone { outcome, dry_run })) => {
                    let n = outcome.diff.len();
                    if !outcome.failures.is_empty() {
                        self.toasts.push(ToastKind::Error, &format!("Couldn't put back {}: {}", format::count(outcome.failures.len(), "setting", "settings"), outcome.failures[0]), now);
                    } else if dry_run {
                        self.toasts.push(ToastKind::Success, &format!("Dry run: would undo {}", format::count(n, "change", "changes")), now);
                    } else {
                        self.toasts.push(ToastKind::Success, &format!("Undid {}", format::count(n, "change", "changes")), now);
                    }
                    for w in outcome.warnings.iter().take(2) {
                        self.toasts.push(ToastKind::Info, w, now);
                    }
                    self.history.selected.clear();
                    self.reload_history(now);
                    if self.optimise.states.is_some() {
                        self.optimise.selected.clear();
                        self.start_tweak_states();
                    }
                    self.refresh_optimise_extras();
                    self.refresh_startup();
                    self.after_desktop_change(dry_run, now);
                }
                (_, Ok(r @ (JobResult::TweakStates { .. } | JobResult::TweaksApplied(_) | JobResult::ExplorerRestarted { .. }))) => self.tweaks_finished(r, now),
                (_, Ok(r @ (JobResult::AppsDetected { .. } | JobResult::AppsDone { .. } | JobResult::WingetShow(_) | JobResult::WingetRepaired(_)))) => {
                    self.apps_finished(r, now)
                }
                (_, Ok(r @ (JobResult::PowerPlans(_) | JobResult::PowerChanged(_) | JobResult::Adapters(_) | JobResult::DnsTested(_) | JobResult::BenchDone(_) | JobResult::FixDone { .. }))) => self.more_finished(r, now),
                (_, Ok(r @ (JobResult::SpaceScanned(_) | JobResult::SpaceDupes { .. } | JobResult::SpaceRemoved { .. } | JobResult::SpaceMoved { .. }))) => self.space_finished(r, now),
                (_, Ok(r @ (JobResult::CleanScanned { .. } | JobResult::Cleaned { .. } | JobResult::DismAnalysed(_)))) => self.cleaner_finished(r, now),
                (_, Ok(r @ (JobResult::AppsListed { .. } | JobResult::Uninstalled { .. } | JobResult::LeftoversRemoved(_)))) => self.uninstaller_finished(r, now),
                (_, Ok(r @ JobResult::StartupListed { .. })) => self.startup_finished(r),
                (_, Ok(JobResult::DesktopRead(r))) => self.desktop_read(*r, now),
                (JobKind::DesktopRead, Err(e)) => self.desktop_failed(e, now),
                (_, Ok(r @ (JobResult::FreshPrepared(_) | JobResult::ProfileLoaded { .. } | JobResult::FreshDone(_)))) => self.fresh_finished(r, now),
                (JobKind::ProfileLoad, Err(e)) => self.toasts.push(ToastKind::Error, &crate::pages::fresh::load_error(&e), now),
                (JobKind::UninstallList, Err(e)) => {
                    self.uninstaller.apps.get_or_insert_with(Vec::new);
                    self.toasts.push(ToastKind::Error, &format!("Couldn't list apps: {e}"), now);
                }
                (JobKind::CleanScan, Err(Error::Cancelled)) => {}
                (JobKind::PowerList, Err(e)) => self.optimise.more.plans_error = Some(e.to_string()),
                (JobKind::Adapters, Err(e)) => self.optimise.more.adapters_error = Some(e.to_string()),
                (JobKind::WingetCheck, Err(e)) => self.apps.form.checked = Some(Err(e.to_string())),
                (JobKind::DetectApps, Err(e)) => {
                    self.apps.detected = Some(Default::default());
                    self.toasts.push(ToastKind::Error, &format!("Couldn't check installed apps: {e}"), now);
                }
                (JobKind::Apps, Err(e)) => {
                    if let Some(q) = self.apps.queue.as_mut() {
                        q.summary = Some((Default::default(), self.settings.dry_run));
                    }
                    self.toasts.push(ToastKind::Error, &e.to_string(), now);
                }
                (JobKind::ListRestore, Err(e)) => self.restore.error = Some(e.to_string()),
                (_, Err(Error::ProtectionOff(drive))) => {
                    self.restore.protection_off = true;
                    self.toasts.push(ToastKind::Error, &format!("System Protection is off for {drive}: turn it on in History › Restore points"), now);
                }
                (_, Err(Error::Cancelled)) => self.toasts.push(ToastKind::Info, "Cancelled", now),
                (_, Err(e)) => self.toasts.push(ToastKind::Error, &e.to_string(), now),
            }
        }
    }

    fn content(&mut self, ui: &mut Ui, now: f64) {
        if !self.elevated && !matches!(self.route, Route::Settings) {
            let clicked = crate::ui::banner(
                ui,
                &self.look.pal.clone(),
                crate::ui::Glyph::Shield,
                crate::ui::AMBER,
                "Running without administrator rights",
                "Scanning and previews work. Changing Windows settings, services and restore points needs admin.",
                Some("Restart as admin"),
            );
            if clicked {
                self.relaunch_as_admin(now);
            }
            ui.add_space(18.0);
        }
        match self.route {
            Route::FreshInstall => crate::pages::fresh::show(self, ui, now),
            Route::Apps => crate::pages::apps::show(self, ui, now),
            Route::Optimise => crate::pages::optimise::show(self, ui, now),
            Route::Space => crate::pages::space::show(self, ui, now),
            Route::Cleaner => crate::pages::cleaner::show(self, ui, now),
            Route::Uninstaller => crate::pages::uninstaller::show(self, ui, now),
            Route::Startup => crate::pages::startup::show(self, ui, now),
            Route::Desktop => crate::pages::desktop::show(self, ui, now),
            Route::History => crate::pages::history::show(self, ui, now),
            Route::Settings => crate::pages::settings::show(self, ui, now),
        }
    }
}

impl eframe::App for ToolApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.look.glass {
            [0.0; 4]
        } else {
            self.look.pal.background.to_normalized_gamma_f32()
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let reduced = self.reduced();
        if self.look.update(&ctx, &mut self.settings, reduced, now) {
            self.settings_changed();
        }
        self.drain_jobs(now);
        if !self.jobs.is_empty() && !reduced {
            // Spinners and progress glide while something runs.
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }

        let pal = self.look.pal.clone();
        egui::Panel::left("nav")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .frame(egui::Frame::new().fill(self.look.sidebar_fill()).inner_margin(Margin::symmetric(14, 0)))
            .show(ui, |ui| {
                let r = ui.max_rect().expand2(vec2(14.0, 0.0));
                ui.painter().vline(r.right() - 0.5, r.y_range(), Stroke::new(1.0, pal.border));
                self.sidebar(ui, now);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(self.look.content_fill()).inner_margin(Margin { left: 36, right: 36, top: 28, bottom: 0 }))
            .show(ui, |ui| {
                let full = ui.max_rect().expand2(vec2(36.0, 28.0));
                crate::ui::ambient(ui.painter(), full, &pal);
                // Pages ease in: fade up from a little below.
                let t = anim::progress(now, self.route_since, PAGE_SECS, reduced);
                if t < 1.0 {
                    ctx.request_repaint();
                }
                let e = anim::ease_out_cubic(t);
                ui.set_opacity(e);
                egui::ScrollArea::vertical().id_salt(self.route.slug()).auto_shrink([false, false]).show(ui, |ui| {
                    ui.add_space(16.0 * (1.0 - e));
                    self.content(ui, now);
                    ui.add_space(40.0);
                });
            });

        crate::pages::space::selection_bar(self, &ctx, now, SIDEBAR_WIDTH);
        self.draw_dialog(&ctx, now);
        let pal = self.look.pal.clone();
        self.toasts.draw(&ctx, &pal, now, reduced, SIDEBAR_WIDTH);
        #[cfg(feature = "testhook")]
        crate::testhook::run(self, &ctx, now);
    }
}

fn windows_label() -> String {
    let build = motion_ui::winprefs::windows_build();
    let name = if build >= 22000 { "Windows 11" } else { "Windows 10" };
    format!("{name} · build {build}")
}
