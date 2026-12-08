//! Developer builds only (`--features testhook`): with MOTIONTOOL_TEST_SHOTS
//! set to a folder, visits every page, saves a PNG of each (plus the undo
//! test dialog), then closes. Use with MOTIONTOOL_TEST_OFFSCREEN=1 and
//! MOTIONTOOL_DATA_DIR so it never touches your real settings or history.

use std::path::PathBuf;

use eframe::egui;

use crate::app::{Route, ToolApp};

#[derive(Default)]
pub struct TestState {
    step: usize,
    step_since: Option<f64>,
    waiting: bool,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

enum Shot {
    Page(Route),
    SelfTestDialog,
    /// Confirms the test change, then shows History with the entry open.
    Applied,
    UndoDialog,
    /// Confirms the undo (so the test leaves nothing behind).
    Undone,
    /// Apps page once detection finished, with the install confirm dialog.
    AppsDialog,
    /// Confirms that dialog in DRY RUN (forced on), so nothing is installed.
    AppsDryRun,
    /// Optimise once states are read, with the telemetry tweak opened up.
    TweaksPage,
    TweaksAdvanced,
    /// Confirm dialog for every Essential tweak not yet applied.
    TweaksDialog,
    /// Confirms it in DRY RUN (forced on), so nothing changes.
    TweaksDryRun,
    /// The Max FPS preset ticked (nothing applied), on the Gaming tab.
    TweaksPreset,
    /// The other Optimise sections (read-only views).
    Section(crate::pages::optimise::Section),
    /// Preview dialog for switching power plan (closed again, never confirmed).
    PowerDialog,
    /// Runs the benchmark once (saved in the test data folder).
    Bench,
    /// Space Explorer: scans MOTIONTOOL_TEST_SPACE (default C:), read-only.
    SpaceScan,
    SpaceTab(crate::pages::space::Tab),
    /// Treemap zoomed into the biggest folder.
    SpaceZoom,
    /// The three largest files selected: the floating bar.
    SpaceSelect,
    /// Recycle preview for them (closed again, never confirmed).
    SpaceRemoveDialog,
    /// Duplicate search in this repo's folder.
    SpaceDupes,
    /// Cleaner once measured, with the temp item opened up.
    Cleaner,
    /// The clean confirm dialog for the recommended items.
    CleanDialog,
    /// Confirms it in DRY RUN (forced on), so nothing is deleted.
    CleanDryRun,
    /// Uninstaller once the list is read.
    Uninstaller,
    UninstallerByUse,
    /// Two per-user apps ticked, with the uninstall dialog (preview).
    UninstallDialog,
    /// Confirms it in DRY RUN (forced on): nothing runs; leftovers are only looked for.
    UninstallDryRun,
    /// The leftovers removal dialog (closed again, never confirmed).
    LeftoversDialog,
    Startup,
    /// Preview of turning the first entry off (closed again, never confirmed).
    StartupDialog,
    Services,
    /// Fresh Install with no profile: the choices.
    FreshChoose,
    /// A Max FPS starter plus the Essentials bundle, reviewed (apps step open).
    FreshReview,
    /// The optimise step opened instead.
    FreshOptimise,
    /// The run dialog (dry run forced on first).
    FreshDialog,
    /// Confirms it in DRY RUN: every step rehearsed, nothing changed.
    FreshDryRun,
    /// The restart dialog (closed again, never confirmed).
    FreshRestart,
}

fn shots() -> Vec<Shot> {
    let mut v: Vec<Shot> = Route::ALL.iter().map(|r| Shot::Page(*r)).collect();
    v.push(Shot::SelfTestDialog);
    v.push(Shot::Applied);
    v.push(Shot::UndoDialog);
    v.push(Shot::Undone);
    v.push(Shot::AppsDialog);
    v.push(Shot::AppsDryRun);
    v.push(Shot::TweaksPage);
    v.push(Shot::TweaksAdvanced);
    v.push(Shot::TweaksDialog);
    v.push(Shot::TweaksDryRun);
    v.push(Shot::TweaksPreset);
    use crate::pages::optimise::Section;
    for s in [Section::Power, Section::Dns, Section::Updates, Section::Features] {
        v.push(Shot::Section(s));
    }
    v.push(Shot::PowerDialog);
    v.push(Shot::Bench);
    let m7 = [Shot::FreshChoose, Shot::FreshReview, Shot::FreshOptimise, Shot::FreshDialog, Shot::FreshDryRun, Shot::FreshRestart];
    if std::env::var("MOTIONTOOL_TEST_ONLY").is_ok_and(|o| o == "m7") {
        return m7.into_iter().collect();
    }
    let m6 = [Shot::Cleaner, Shot::CleanDialog, Shot::CleanDryRun, Shot::Uninstaller, Shot::UninstallerByUse, Shot::UninstallDialog, Shot::UninstallDryRun, Shot::LeftoversDialog, Shot::Startup, Shot::StartupDialog, Shot::Services];
    if std::env::var("MOTIONTOOL_TEST_ONLY").is_ok_and(|o| o == "m6") {
        return m6.into_iter().collect();
    }
    v.extend(m6);
    v.extend(m7);
    if std::env::var("MOTIONTOOL_TEST_ONLY").is_ok_and(|o| o == "space") {
        v.clear();
        v.push(Shot::Page(Route::Space));
    }
    use crate::pages::space::Tab;
    v.push(Shot::SpaceScan);
    v.push(Shot::SpaceZoom);
    v.push(Shot::SpaceTab(Tab::Folders));
    v.push(Shot::SpaceTab(Tab::Files));
    v.push(Shot::SpaceSelect);
    v.push(Shot::SpaceRemoveDialog);
    v.push(Shot::SpaceTab(Tab::Suggestions));
    v.push(Shot::SpaceDupes);
    v
}

pub fn run(app: &mut ToolApp, ctx: &egui::Context, now: f64) {
    let Some(dir) = std::env::var_os("MOTIONTOOL_TEST_SHOTS").map(PathBuf::from) else { return };
    ctx.request_repaint();
    let list = shots();
    if app.test.step >= list.len() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        return;
    }
    let since = match app.test.step_since {
        Some(s) => s,
        None => {
        tracing::info!("test shot {} starts", app.test.step);
        match list[app.test.step] {
            Shot::Page(r) => {
                app.dialog = None;
                app.go(r, now);
            }
            Shot::SelfTestDialog => {
                app.go(Route::History, now);
                app.ask_self_test(now);
            }
            Shot::Applied | Shot::Undone => app.confirm_dialog(now),
            Shot::UndoDialog => {
                let ids: Vec<u64> = app.history.entries.iter().filter(|e| e.is_active()).map(|e| e.id).collect();
                app.ask_undo(ids, now);
            }
            Shot::AppsDialog => {
                app.dialog = None;
                app.go(Route::Apps, now);
            }
            Shot::AppsDryRun => {
                app.settings.dry_run = true;
                app.confirm_dialog(now);
            }
            Shot::TweaksPage => {
                app.dialog = None;
                app.go(Route::Optimise, now);
                app.optimise.expanded.insert("telemetry".into());
            }
            Shot::TweaksAdvanced => app.optimise.group = motiontool_core::tweaks::Group::Advanced,
            Shot::TweaksDialog => {
                app.optimise.group = motiontool_core::tweaks::Group::Essential;
                app.optimise.expanded.clear();
                let states = app.optimise.states.clone().unwrap_or_default();
                let ids: Vec<String> = app.optimise.catalogue.in_group(motiontool_core::tweaks::Group::Essential).filter(|t| !matches!(states.get(&t.id), Some(motiontool_core::tweaks::State::Applied | motiontool_core::tweaks::State::NotOnThisPc))).map(|t| t.id.clone()).collect();
                app.optimise.selected = ids.iter().cloned().collect();
                app.ask_tweaks(ids, now);
            }
            Shot::TweaksDryRun => {
                app.settings.dry_run = true;
                app.confirm_dialog(now);
            }
            Shot::TweaksPreset => {
                app.dialog = None;
                app.optimise.group = motiontool_core::tweaks::Group::Gaming;
                app.pick_preset("max-fps", now);
            }
            Shot::Section(sec) => {
                app.dialog = None;
                app.optimise.selected.clear();
                app.optimise.section = sec;
                app.route_since = now;
            }
            Shot::PowerDialog => {
                app.optimise.section = crate::pages::optimise::Section::Power;
                if let Some(p) = app.optimise.more.plans.clone().and_then(|p| p.into_iter().find(|s| !s.active)) {
                    app.ask_settings(&format!("Switch to {}", p.name), "power", vec![motiontool_core::power::activate_action(&p.guid)], "Recorded in History: Undo switches back to the plan you're on now.", now);
                }
            }
            Shot::Bench => {
                app.dialog = None;
                app.optimise.section = crate::pages::optimise::Section::Benchmark;
                app.route_since = now;
                app.start_bench("Before".into());
            }
            Shot::SpaceScan => {
                app.dialog = None;
                app.go(Route::Space, now);
                let root = std::env::var("MOTIONTOOL_TEST_SPACE").unwrap_or_else(|_| "C:\\".into());
                app.start_scan(PathBuf::from(root), now);
            }
            Shot::SpaceZoom => {
                if let Some(t) = app.space.tree.as_ref() {
                    if let Some(&c) = t.children(motiontool_core::space::ROOT).iter().find(|&&c| t.node(c).is_dir()) {
                        app.set_focus(c, None, now);
                    }
                }
            }
            Shot::SpaceTab(tab) => {
                app.dialog = None;
                if tab == crate::pages::space::Tab::Folders {
                    let root = motiontool_core::space::ROOT;
                    if let Some(t) = app.space.tree.as_ref() {
                        if let Some(&c) = t.children(root).first() {
                            app.space.expanded.insert(c);
                        }
                    }
                }
                app.space.tab = tab;
                app.route_since = now;
            }
            Shot::SpaceSelect => {
                if let Some((_, _, list)) = app.space.files.as_ref() {
                    let pick: Vec<_> = list.iter().take(3).copied().collect();
                    app.space.selected.extend(pick);
                }
            }
            Shot::SpaceRemoveDialog => app.ask_space_remove(false, now),
            Shot::Cleaner => {
                app.dialog = None;
                app.go(Route::Cleaner, now);
                app.cleaner.expanded.insert("user-temp".into());
            }
            Shot::CleanDialog => {
                app.cleaner.expanded.clear();
                app.ask_clean(now);
            }
            Shot::CleanDryRun => {
                app.settings.dry_run = true;
                app.confirm_dialog(now);
            }
            Shot::Uninstaller => {
                app.dialog = None;
                app.go(Route::Uninstaller, now);
            }
            Shot::UninstallerByUse => app.uninstaller.sort = crate::pages::uninstaller::Sort::LastUsed,
            Shot::UninstallDialog => {
                app.uninstaller.sort = crate::pages::uninstaller::Sort::Size;
                let picks: Vec<String> = app.uninstaller.apps.as_ref().map(|a| a.iter().filter(|a| a.hive != Some(motiontool_core::system::Hive::LocalMachine) && !a.cannot_remove).take(2).map(|a| a.id.clone()).collect()).unwrap_or_default();
                app.uninstaller.selected = picks.into_iter().collect();
                app.ask_uninstall(now);
            }
            Shot::UninstallDryRun => {
                app.settings.dry_run = true;
                if app.dialog.as_ref().is_some_and(|d| d.blocked.is_none()) {
                    app.confirm_dialog(now);
                }
            }
            Shot::LeftoversDialog => app.ask_remove_leftovers(now),
            Shot::Startup => {
                app.dialog = None;
                app.go(Route::Startup, now);
            }
            Shot::StartupDialog => {
                let first = app.startup.entries.as_ref().and_then(|e| e.iter().find(|e| e.enabled && !e.missing).map(|e| e.name.clone()));
                if let Some(name) = first {
                    app.test_toggle_startup(&name, now);
                }
            }
            Shot::Services => {
                app.dialog = None;
                app.startup.tab = 1;
                app.route_since = now;
            }
            Shot::FreshChoose => {
                app.dialog = None;
                app.fresh.profile = None;
                app.fresh.report = None;
                app.go(Route::FreshInstall, now);
            }
            Shot::FreshReview => {
                let tcat = motiontool_core::tweaks::Catalogue::builtin();
                let mut p = motiontool_core::profile::starters(&tcat).into_iter().find(|p| p.optimise.preset.as_deref() == Some("max-fps")).unwrap_or_default();
                p.name = "Gaming PC".into();
                let cat = motiontool_core::apps::Catalogue::builtin();
                p.apps.install = cat.bundles.iter().find(|b| b.id == "louis-essentials").map(|b| b.apps.clone()).unwrap_or_default();
                p.optimise.dns = Some("cloudflare".into());
                app.fresh_use(p, "Starting point: Gaming: Max FPS".into(), now);
                app.fresh.open.insert(motiontool_core::fresh::StepKind::Apps);
            }
            Shot::FreshOptimise => {
                app.fresh.open.clear();
                app.fresh.open.insert(motiontool_core::fresh::StepKind::Optimise);
                app.fresh.shown_at = now;
            }
            Shot::FreshDialog => {
                app.fresh.open.clear();
                app.settings.dry_run = true;
                app.ask_fresh_run(now);
            }
            Shot::FreshDryRun => {
                // Dry run was forced on for the dialog: nothing installs or changes.
                if app.settings.dry_run && app.dialog.as_ref().is_some_and(|d| d.blocked.is_none()) {
                    app.confirm_dialog(now);
                }
            }
            Shot::FreshRestart => app.ask_restart(now),
            Shot::SpaceDupes => {
                app.dialog = None;
                app.space.tab = crate::pages::space::Tab::Duplicates;
                app.space.selected.clear();
                app.space.dupe_min_mb = 10;
                let target = std::env::var("MOTIONTOOL_TEST_DUPES").map(PathBuf::from).unwrap_or_else(|_| std::env::current_dir().unwrap_or_default());
                if let Some(id) = app.space.tree.as_ref().and_then(|t| t.find(&target)) {
                    app.space.focus = id;
                    app.start_dupes(id);
                }
                app.route_since = now;
            }
        }
            app.test.step_since = Some(now);
            now
        }
    };
    if !app.test.waiting && now - since > 1.2 {
        let name = match list[app.test.step] {
            Shot::Page(r) => r.slug().to_string(),
            Shot::SelfTestDialog => "dialog".to_string(),
            Shot::Applied => "applied".to_string(),
            Shot::UndoDialog => "undo-dialog".to_string(),
            Shot::Undone => "undone".to_string(),
            Shot::AppsDialog => "apps-dialog".to_string(),
            Shot::AppsDryRun => "apps-dryrun".to_string(),
            Shot::TweaksPage => "tweaks".to_string(),
            Shot::TweaksAdvanced => "tweaks-advanced".to_string(),
            Shot::TweaksDialog => "tweaks-dialog".to_string(),
            Shot::TweaksDryRun => "tweaks-dryrun".to_string(),
            Shot::TweaksPreset => "tweaks-preset".to_string(),
            Shot::Section(s) => format!("optimise-{}", s.label().split_whitespace().next().unwrap_or("x").to_lowercase()),
            Shot::PowerDialog => "power-dialog".to_string(),
            Shot::Bench => "benchmark".to_string(),
            Shot::SpaceScan => "space-treemap".to_string(),
            Shot::SpaceZoom => "space-zoom".to_string(),
            Shot::SpaceTab(t) => format!("space-{}", t.label().split_whitespace().last().unwrap_or("x").to_lowercase()),
            Shot::SpaceSelect => "space-selected".to_string(),
            Shot::SpaceRemoveDialog => "space-recycle-dialog".to_string(),
            Shot::SpaceDupes => "space-duplicates".to_string(),
            Shot::Cleaner => "cleaner".to_string(),
            Shot::CleanDialog => "clean-dialog".to_string(),
            Shot::CleanDryRun => "clean-dryrun".to_string(),
            Shot::Uninstaller => "uninstaller".to_string(),
            Shot::UninstallerByUse => "uninstaller-by-use".to_string(),
            Shot::UninstallDialog => "uninstall-dialog".to_string(),
            Shot::UninstallDryRun => "uninstall-dryrun".to_string(),
            Shot::LeftoversDialog => "leftovers-dialog".to_string(),
            Shot::Startup => "startup".to_string(),
            Shot::StartupDialog => "startup-dialog".to_string(),
            Shot::Services => "services".to_string(),
            Shot::FreshChoose => "fresh-choose".to_string(),
            Shot::FreshReview => "fresh-review".to_string(),
            Shot::FreshOptimise => "fresh-optimise".to_string(),
            Shot::FreshDialog => "fresh-dialog".to_string(),
            Shot::FreshDryRun => "fresh-dryrun".to_string(),
            Shot::FreshRestart => "fresh-restart-dialog".to_string(),
        };
        let busy = |k| app.busy(k);
        use crate::app::JobKind as K;
        let wait = match list[app.test.step] {
            Shot::Cleaner => !app.cleaner.scanned || busy(K::CleanScan),
            Shot::CleanDryRun => busy(K::Clean) || now - since < 2.4,
            Shot::Uninstaller => app.uninstaller.apps.is_none() || busy(K::UninstallList),
            Shot::UninstallDryRun => busy(K::Uninstall) || now - since < 2.4,
            Shot::Startup => app.startup.entries.is_none() || busy(K::StartupList),
            Shot::FreshReview | Shot::FreshOptimise => app.fresh.prep.is_none() || busy(K::FreshPrepare),
            Shot::FreshDryRun => busy(K::FreshRun) || app.fresh.report.is_none() || now - since < 2.4,
            _ => false,
        };
        if wait && now - since < 90.0 {
            return;
        }
        if let Shot::Section(sec) = list[app.test.step] {
            use crate::pages::optimise::Section;
            let more = &app.optimise.more;
            let waiting = match sec {
                Section::Power => more.plans.is_none(),
                Section::Dns => more.adapters.is_none(),
                _ => false,
            };
            if waiting && now - since < 20.0 {
                return;
            }
        }
        if matches!(list[app.test.step], Shot::SpaceScan) && (app.busy(crate::app::JobKind::SpaceScan) || app.space.tree.is_none() || now - since < 2.0) && now - since < 120.0 {
            return;
        }
        if matches!(list[app.test.step], Shot::SpaceDupes) && (app.busy(crate::app::JobKind::SpaceDupes) || now - since < 2.0) && now - since < 180.0 {
            return;
        }
        if matches!(list[app.test.step], Shot::Bench) && (app.busy(crate::app::JobKind::Bench) || now - since < 2.0) && now - since < 40.0 {
            return;
        }
        if matches!(list[app.test.step], Shot::AppsDialog) {
            // Wait for detection (winget export), then open the confirm dialog.
            if app.apps.detected.is_none() && now - since < 40.0 {
                return;
            }
            if app.dialog.is_none() {
                let ids: Vec<String> = app.apps.selected.iter().cloned().collect();
                app.ask_apps(motiontool_core::apps::Op::Install, ids, now);
                app.test.step_since = Some(now);
                return;
            }
            if now - since < 1.2 {
                return;
            }
        }
        if matches!(list[app.test.step], Shot::TweaksPage) && app.optimise.states.is_none() && now - since < 20.0 {
            return;
        }
        if matches!(list[app.test.step], Shot::TweaksDryRun) && (app.busy(crate::app::JobKind::Tweaks) || now - since < 2.4) {
            return;
        }
        if matches!(list[app.test.step], Shot::AppsDryRun) && (app.busy(crate::app::JobKind::Apps) || now - since < 2.4) {
            return;
        }
        if matches!(list[app.test.step], Shot::Applied | Shot::Undone) {
            if let (Shot::Applied, Some(e)) = (&list[app.test.step], app.history.entries.first()) {
                app.history.expanded.insert(e.id);
                app.history.selected.insert(e.id);
            }
            if now - since < 2.4 {
                return;
            }
        }
        let theme = std::env::var("MOTIONTOOL_TEST_THEME").unwrap_or_else(|_| "default".into());
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{:02}-{theme}-{name}.png", app.test.step));
        let done = app.test.done.clone();
        ctx.request_screenshot(move |image| {
            save_png(&path, &image);
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        app.test.waiting = true;
        return;
    }
    if app.test.waiting && app.test.done.swap(false, std::sync::atomic::Ordering::SeqCst) {
        app.test.step += 1;
        app.test.step_since = None;
        app.test.waiting = false;
    }
}

fn save_png(path: &std::path::Path, image: &egui::ColorImage) {
    let [w, h] = image.size;
    let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
        let _ = buf.save(path);
    }
}
