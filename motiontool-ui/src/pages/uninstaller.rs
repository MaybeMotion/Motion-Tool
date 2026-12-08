//! App Uninstaller: every installed app (desktop and Store) with its real
//! size, install date and last use, sortable and searchable. Tick apps for a
//! batch: quiet where the installer allows it, otherwise each uninstaller
//! opens its own window. Afterwards, whatever the apps left behind is listed
//! for review: files go to the Recycle Bin, registry keys are backed up first.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use eframe::egui::{self, pos2, vec2, Align2, Color32, ColorImage, Id, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold};
use motiontool_core::history::DiffLine;
use motiontool_core::safety::Guard;
use motiontool_core::shellicon::{self, Rgba};
use motiontool_core::system::Hive;
use motiontool_core::uninstall::leftovers::{self, Leftover, Removed, What};
use motiontool_core::uninstall::run::{self, Outcome};
use motiontool_core::uninstall::{self, App, Source};
use motiontool_core::{format, paths, restore, task};

use crate::app::{Job, JobKind, JobResult, ToolApp};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, checkbox, checkbox_at, corner, one_line, page_title, para, pill, section, skeleton, Glyph, Kind, AMBER};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Sort {
    #[default]
    Size,
    LastUsed,
    Installed,
    Name,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Show {
    #[default]
    All,
    Desktop,
    Store,
}

/// One app's leftovers under review.
#[derive(Clone)]
pub struct LeftGroup {
    pub app: String,
    pub items: Vec<Leftover>,
    pub picked: Vec<bool>,
}

#[derive(Default)]
pub struct UninstallView {
    pub apps: Option<Vec<App>>,
    pub icons: HashMap<String, Rgba>,
    pub textures: HashMap<String, Option<TextureHandle>>,
    pub selected: BTreeSet<String>,
    pub search: String,
    pub sort: Sort,
    pub show: Show,
    /// Let each uninstaller show its own window instead of running quietly.
    pub interactive: bool,
    pub outcomes: Option<(Vec<(String, Outcome)>, bool)>,
    pub leftovers: Vec<LeftGroup>,
    pub leftovers_dry: bool,
    pub removed: Option<Removed>,
    started: bool,
}

/// Icons for apps: their own exe's icon (DisplayIcon), in the background.
pub fn icons_for(paths: Vec<(String, PathBuf)>) -> HashMap<String, Rgba> {
    paths.into_iter().filter_map(|(id, p)| shellicon::load(&p, 32).map(|i| (id, i))).collect()
}

pub fn texture(ctx: &egui::Context, cache: &mut HashMap<String, Option<TextureHandle>>, icons: &HashMap<String, Rgba>, id: &str) -> Option<TextureHandle> {
    if let Some(t) = cache.get(id) {
        return t.clone();
    }
    let t = icons.get(id).map(|i| ctx.load_texture(format!("shell-icon-{id}"), ColorImage::from_rgba_unmultiplied([i.size, i.size], &i.pixels), TextureOptions::LINEAR));
    cache.insert(id.to_string(), t.clone());
    t
}

fn date(t: Option<SystemTime>) -> String {
    t.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%-d %b %Y").to_string()).unwrap_or_else(|| "-".into())
}

/// "3 days ago", "Today".
fn ago(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "-".into() };
    let days = SystemTime::now().duration_since(t).map(|d| d.as_secs() / 86_400).unwrap_or(0);
    match days {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=60 => format!("{days} days ago"),
        _ => date(Some(t)),
    }
}

impl ToolApp {
    pub fn start_app_list(&mut self) {
        if self.busy(JobKind::UninstallList) {
            return;
        }
        self.uninstaller.started = true;
        let task = task::spawn("app list", self.waker(), |r| {
            let cancel = r.cancel_flag();
            let apps = uninstall::list(true, true, &|s| r.progress(None, s), &|| cancel.load(Ordering::Relaxed));
            r.progress(None, "Loading icons…");
            let icons = icons_for(apps.iter().filter_map(|a| Some((a.id.clone(), a.icon.clone()?))).collect());
            Ok(JobResult::AppsListed { apps, icons })
        });
        self.jobs.push(Job { kind: JobKind::UninstallList, task });
    }

    pub fn ask_uninstall(&mut self, now: f64) {
        let Some(apps) = &self.uninstaller.apps else { return };
        let quiet = !self.uninstaller.interactive;
        let picked: Vec<&App> = apps.iter().filter(|a| self.uninstaller.selected.contains(&a.id)).collect();
        if picked.is_empty() {
            return;
        }
        let mut lines = Vec::new();
        let mut ids = Vec::new();
        let mut needs_admin = false;
        let mut windows = 0;
        for a in &picked {
            let size = a.best_size().map(format::bytes).unwrap_or_default();
            match run::plan(a, quiet) {
                Ok(p) => {
                    if !p.quiet() {
                        windows += 1;
                    }
                    if quiet && p.quiet() && a.hive == Some(Hive::LocalMachine) {
                        needs_admin = true;
                    }
                    lines.push(DiffLine { target: a.name.clone(), before: format!("{} {}", a.version, size).trim().to_string(), after: p.describe(), unchanged: false, note: (!p.quiet()).then(|| "Opens its own window: click through it to finish".into()), needs_admin: a.hive == Some(Hive::LocalMachine) });
                    ids.push(a.id.clone());
                }
                Err(e) => lines.push(DiffLine { target: a.name.clone(), before: a.version.clone(), after: "left alone".into(), unchanged: true, note: Some(e.to_string()), needs_admin: false }),
            }
        }
        let n = ids.len();
        let summary = format!(
            "Runs each app's own uninstaller{}, one after another. Afterwards you'll see anything they left behind, to review.{}",
            if quiet { ", quietly where it can" } else { "" },
            if windows > 0 { format!(" {} will open {} own window.", format::count(windows, "app", "apps"), if windows == 1 { "its" } else { "their" }) } else { String::new() }
        );
        let mut d = Dialog::new(DialogKind::Uninstall { ids, quiet }, format!("Uninstall {}?", format::count(n, "app", "apps")), summary, lines, now);
        d.confirm = "Uninstall".into();
        d.danger = true;
        d.restore_point_available = self.elevated;
        d.restore_point = self.settings.auto_restore_point && self.elevated;
        if n == 0 {
            d.blocked = Some("None of these can be uninstalled here.".into());
        } else if needs_admin && !self.elevated {
            d.blocked = Some("Quiet uninstalls of apps installed for all users need admin. Restart as admin, or turn on \"Show each uninstaller\" to click through them.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_uninstall(&mut self, ids: Vec<String>, quiet: bool, restore_first: bool) {
        let Some(all) = self.uninstaller.apps.clone() else { return };
        let dry = self.settings.dry_run;
        let picked: Vec<App> = ids.iter().filter_map(|id| all.iter().find(|a| &a.id == id).cloned()).collect();
        let others: Vec<PathBuf> = all.iter().filter(|a| !ids.contains(&a.id)).filter_map(|a| a.install_location.clone()).collect();
        self.uninstaller.outcomes = None;
        self.uninstaller.leftovers.clear();
        self.uninstaller.removed = None;
        let task = task::spawn("uninstall", self.waker(), move |r| {
            if restore_first {
                r.progress(None, "Creating a restore point first…");
                restore::create(&format!("Before uninstalling {}", format::count(picked.len(), "app", "apps")), dry)?;
            }
            let cancel = r.cancel_flag();
            let stop = || cancel.load(Ordering::Relaxed);
            let n = picked.len().max(1);
            let mut outcomes = Vec::new();
            let mut lefts = Vec::new();
            let guard = Guard::system();
            let places = leftovers::Places::system();
            for (i, a) in picked.iter().enumerate() {
                if stop() {
                    break;
                }
                let plan = match run::plan(a, quiet) {
                    Ok(p) => p,
                    Err(e) => {
                        outcomes.push((a.name.clone(), Outcome::Failed(e.to_string())));
                        continue;
                    }
                };
                let what = if plan.quiet() { "Uninstalling" } else { "Waiting for the uninstaller window:" };
                r.progress(Some(i as f32 / n as f32), format!("{what} {} ({}/{})", a.name, i + 1, picked.len()));
                let out = run::uninstall(a, &plan, dry, &stop);
                if !matches!(out, Outcome::Failed(_)) {
                    r.progress(Some((i as f32 + 0.9) / n as f32), format!("Looking for what {} left behind…", a.name));
                    let still = dry || run::still_listed(a);
                    let found = leftovers::find(a, &others, &places, &guard, still && !dry);
                    if !found.is_empty() {
                        lefts.push((a.name.clone(), found));
                    }
                }
                outcomes.push((a.name.clone(), out));
            }
            Ok(JobResult::Uninstalled { outcomes, leftovers: lefts, dry_run: dry })
        });
        self.jobs.push(Job { kind: JobKind::Uninstall, task });
    }

    pub fn ask_remove_leftovers(&mut self, now: f64) {
        let mut lines = Vec::new();
        let mut needs_admin = false;
        for g in &self.uninstaller.leftovers {
            for (l, &on) in g.items.iter().zip(&g.picked) {
                if !on {
                    continue;
                }
                let (after, admin) = match &l.what {
                    What::Key { hive, .. } => ("deleted (backed up first)", *hive == Hive::LocalMachine),
                    _ => ("Recycle Bin", false),
                };
                needs_admin |= admin;
                lines.push(DiffLine { target: l.label(), before: if l.bytes > 0 { format::bytes(l.bytes) } else { g.app.clone() }, after: after.into(), unchanged: false, note: None, needs_admin: admin });
            }
        }
        if lines.is_empty() {
            return;
        }
        let mut d = Dialog::new(DialogKind::RemoveLeftovers, format!("Remove {}?", format::count(lines.len(), "leftover", "leftovers")), "Files and folders go to the Recycle Bin. Registry keys are saved to a .reg backup in MotionTool's data folder before they're deleted; double-click it to put them back.".into(), lines, now);
        d.confirm = "Remove".into();
        d.restore_point = false;
        d.restore_point_available = false;
        if needs_admin && !self.elevated {
            d.blocked = Some("Some of these registry keys are for all users and need admin. Restart as admin, or untick them.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_remove_leftovers(&mut self) {
        let dry = self.settings.dry_run;
        let items: Vec<Leftover> = self.uninstaller.leftovers.iter().flat_map(|g| g.items.iter().zip(&g.picked).filter(|(_, &on)| on).map(|(l, _)| l.clone())).collect();
        let task = task::spawn("leftovers", self.waker(), move |r| {
            let guard = Guard::system();
            let removed = leftovers::remove(&items, &guard, &paths::data_dir().join("backups"), dry, &mut |s| r.progress(None, s))?;
            Ok(JobResult::LeftoversRemoved(removed))
        });
        self.jobs.push(Job { kind: JobKind::Leftovers, task });
    }

    pub fn uninstaller_finished(&mut self, r: JobResult, now: f64) {
        match r {
            JobResult::AppsListed { apps, icons } => {
                let ids: BTreeSet<String> = apps.iter().map(|a| a.id.clone()).collect();
                self.uninstaller.selected.retain(|id| ids.contains(id));
                self.uninstaller.apps = Some(apps);
                self.uninstaller.icons = icons;
                self.uninstaller.textures.clear();
            }
            JobResult::Uninstalled { outcomes, leftovers, dry_run } => {
                let removed = outcomes.iter().filter(|(_, o)| matches!(o, Outcome::Removed { .. })).count();
                let failed: Vec<&(String, Outcome)> = outcomes.iter().filter(|(_, o)| matches!(o, Outcome::Failed(_) | Outcome::StillListed)).collect();
                let restart = outcomes.iter().any(|(_, o)| matches!(o, Outcome::Removed { restart_needed: true }));
                if dry_run {
                    self.toasts.push(ToastKind::Success, &format!("Dry run: would uninstall {}", format::count(outcomes.len(), "app", "apps")), now);
                } else if removed > 0 {
                    self.toasts.push(ToastKind::Success, &format!("Uninstalled {}{}", format::count(removed, "app", "apps"), if restart { "; restart Windows to finish" } else { "" }), now);
                }
                if let Some((name, o)) = failed.first() {
                    let why = match o {
                        Outcome::Failed(e) => e.clone(),
                        _ => "still listed afterwards (cancelled, or it needs a restart)".into(),
                    };
                    self.toasts.push(ToastKind::Error, &format!("{name}: {why}"), now);
                }
                self.uninstaller.leftovers = leftovers.into_iter().map(|(app, items)| LeftGroup { picked: items.iter().map(|l| l.suggested).collect(), app, items }).collect();
                self.uninstaller.leftovers_dry = dry_run;
                self.uninstaller.outcomes = Some((outcomes, dry_run));
                self.uninstaller.selected.clear();
                if !dry_run {
                    self.start_app_list();
                }
            }
            JobResult::LeftoversRemoved(rm) => {
                let text = if rm.dry_run {
                    format!("Dry run: would remove {} and {}", format::count(rm.items, "item", "items"), format::count(rm.keys, "registry key", "registry keys"))
                } else {
                    format!("Removed {} ({}) and {}", format::count(rm.items, "item", "items"), format::bytes(rm.files_bytes), format::count(rm.keys, "registry key", "registry keys"))
                };
                self.toasts.push(ToastKind::Success, &text, now);
                if let Some(f) = rm.failed.first() {
                    self.toasts.push(ToastKind::Error, &format!("{} not removed: {f}", format::count(rm.failed.len(), "item", "items")), now);
                }
                if !rm.dry_run {
                    self.uninstaller.leftovers.clear();
                }
                self.uninstaller.removed = Some(rm);
            }
            _ => {}
        }
    }
}

pub fn show(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    page_title(ui, &pal, "Uninstaller", "Every installed app with its real size and when you last used it. Uninstalls run the app's own uninstaller, then show what it left behind.");
    if !app.uninstaller.started {
        app.start_app_list();
    }
    running_card(app, ui, now);
    outcome_card(app, ui);
    leftovers_card(app, ui, now);
    toolbar(app, ui, now);
    ui.add_space(10.0);
    let Some(apps) = app.uninstaller.apps.clone() else {
        for i in 0..8 {
            card(ui, &pal, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                let p = ui.painter();
                skeleton(p, Rect::from_min_size(r.min + vec2(30.0, 0.0), vec2(34.0, 34.0)), &pal, now, reduced);
                skeleton(p, Rect::from_min_size(r.min + vec2(78.0, 3.0), vec2(r.width() * (0.25 + 0.04 * (i % 3) as f32), 13.0)), &pal, now, reduced);
                skeleton(p, Rect::from_min_size(r.min + vec2(78.0, 23.0), vec2(r.width() * 0.18, 9.0)), &pal, now, reduced);
                skeleton(p, Rect::from_min_size(pos2(r.right() - 330.0, r.top() + 10.0), vec2(320.0, 14.0)), &pal, now, reduced);
            });
            ui.add_space(6.0);
        }
        if !reduced {
            ui.ctx().request_repaint();
        }
        return;
    };
    list(app, ui, &apps, now);
}

fn toolbar(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let busy = app.busy(JobKind::Uninstall) || app.busy(JobKind::UninstallList);
    let n = app.uninstaller.selected.len();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let label = if n == 0 { "Uninstall selected".to_string() } else { format!("Uninstall selected ({n})") };
        if button_icon(ui, &pal, Some(Glyph::Trash), &label, Kind::Danger, n > 0 && !busy).clicked() {
            app.ask_uninstall(now);
        }
        if button(ui, &pal, "Refresh", Kind::Secondary, !busy).clicked() {
            app.start_app_list();
        }
        if n > 0 && button(ui, &pal, "Clear selection", Kind::Ghost, true).clicked() {
            app.uninstaller.selected.clear();
        }
        ui.add_space(6.0);
        checkbox(ui, &pal, &mut app.uninstaller.interactive, "Show each uninstaller", reduced);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let w = (ui.available_width() - 12.0).clamp(140.0, 240.0);
            let frame = egui::Frame::new()
                .fill(pal.text.gamma_multiply(0.05))
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(corner(9.0))
                .inner_margin(egui::Margin { left: 30, right: 10, top: 7, bottom: 7 })
                .show(ui, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut app.uninstaller.search).hint_text("Search apps").frame(egui::Frame::NONE).desired_width(w - 40.0).font(regular(13.0)));
                });
            let r = frame.response.rect;
            let c = pos2(r.left() + 16.0, r.center().y);
            ui.painter().circle_stroke(c + vec2(-1.0, -1.0), 4.6, Stroke::new(1.5, pal.muted));
            ui.painter().line_segment([c + vec2(2.4, 2.4), c + vec2(5.5, 5.5)], Stroke::new(1.6, pal.muted));
        });
    });
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        let sorts = [Sort::Size, Sort::LastUsed, Sort::Installed, Sort::Name];
        let labels: Vec<String> = ["Largest", "Last used", "Newest", "Name"].iter().map(|s| s.to_string()).collect();
        let cur = sorts.iter().position(|s| *s == app.uninstaller.sort).unwrap_or(0);
        if let Some(i) = crate::pages::optimise::segmented(ui, &pal, "un-sort", &labels, cur, 420.0, reduced) {
            app.uninstaller.sort = sorts[i];
        }
        ui.add_space(12.0);
        let shows = [Show::All, Show::Desktop, Show::Store];
        let labels: Vec<String> = ["All", "Desktop", "Store"].iter().map(|s| s.to_string()).collect();
        let cur = shows.iter().position(|s| *s == app.uninstaller.show).unwrap_or(0);
        if let Some(i) = crate::pages::optimise::segmented(ui, &pal, "un-show", &labels, cur, 270.0, reduced) {
            app.uninstaller.show = shows[i];
        }
    });
}

fn visible(app: &ToolApp, apps: &[App]) -> Vec<App> {
    let q = app.uninstaller.search.trim().to_lowercase();
    let mut v: Vec<App> = apps
        .iter()
        .filter(|a| match app.uninstaller.show {
            Show::All => true,
            Show::Desktop => a.source == Source::Desktop,
            Show::Store => a.source == Source::Store,
        })
        .filter(|a| q.is_empty() || a.name.to_lowercase().contains(&q) || a.publisher.to_lowercase().contains(&q))
        .cloned()
        .collect();
    match app.uninstaller.sort {
        Sort::Size => v.sort_by_key(|a| std::cmp::Reverse(a.best_size())),
        Sort::LastUsed => v.sort_by_key(|a| a.last_used.map(std::cmp::Reverse)),
        Sort::Installed => v.sort_by_key(|a| std::cmp::Reverse(a.installed)),
        Sort::Name => v.sort_by_key(|a| a.name.to_lowercase()),
    }
    v
}

fn list(app: &mut ToolApp, ui: &mut Ui, apps: &[App], now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let shown = visible(app, apps);
    let total: u64 = shown.iter().filter_map(|a| a.best_size()).sum();
    let last_used_known = apps.iter().any(|a| a.last_used.is_some());
    section(ui, &pal, &format!("{} · {}", format::count(shown.len(), "app", "apps"), format::bytes(total)));
    if !last_used_known {
        crate::pages::space::note(ui, &pal, "\"Last used\" comes from Windows' Prefetch records, which need admin to read.");
        ui.add_space(8.0);
    }
    // Column header.
    let w = ui.available_width();
    let (h, _) = ui.allocate_exact_size(vec2(w, 18.0), Sense::hover());
    let cols = columns(h.right());
    for (x, label) in [(cols.0, "Size"), (cols.1, "Installed"), (cols.2, "Last used")] {
        ui.painter().text(pos2(x, h.center().y), Align2::RIGHT_CENTER, label, semibold(11.0), pal.faint);
    }
    ui.add_space(4.0);
    let catalogue_icons: HashMap<String, String> = app.apps.catalogue.apps.iter().filter_map(|c| Some((c.winget.as_ref()?.to_lowercase(), c.id.clone()))).collect();
    let mut toggles = Vec::new();
    for (i, a) in shown.iter().enumerate() {
        let appear = anim::ease_out_cubic(anim::progress(now, app.route_since + 0.015 * i.min(20) as f64, 0.35, reduced));
        if appear < 1.0 {
            ui.ctx().request_repaint();
        }
        let selected = app.uninstaller.selected.contains(&a.id);
        let (r, resp) = ui.allocate_exact_size(vec2(w, 56.0), Sense::click());
        let r = r.translate(vec2(0.0, 5.0 * (1.0 - appear)));
        let id = Id::unique(("un-row", &a.id));
        let hover = ui.ctx().animate_bool_with_time(id.with("h"), resp.hovered(), 0.14);
        let sel_t = ui.ctx().animate_bool_with_time(id.with("s"), selected, if reduced { 0.0 } else { 0.18 });
        let p = ui.painter().clone();
        let fill = mix(mix(ui::card_fill(&pal), pal.text, 0.025 * hover), pal.accent, 0.08 * sel_t);
        p.rect_filled(r.shrink2(vec2(0.0, 3.0)), corner(11.0), fill.gamma_multiply(appear));
        p.rect_stroke(r.shrink2(vec2(0.0, 3.0)), corner(11.0), Stroke::new(1.0, mix(pal.border, pal.accent, 0.55 * sel_t).gamma_multiply(appear)), StrokeKind::Inside);
        let can = !a.cannot_remove;
        if can {
            let cb = Rect::from_center_size(pos2(r.left() + 22.0, r.center().y), vec2(18.0, 18.0));
            if checkbox_at(ui, &pal, cb, id.with("cb"), selected, reduced) {
                toggles.push(a.id.clone());
            }
        }
        if resp.clicked() && can {
            toggles.push(a.id.clone());
        }
        // Icon: the app's own, a catalogue logo, or a monogram.
        let icon = Rect::from_center_size(pos2(r.left() + 62.0, r.center().y), vec2(32.0, 32.0));
        let tex = texture(ui.ctx(), &mut app.uninstaller.textures, &app.uninstaller.icons, &a.id).or_else(|| a.winget_id.as_ref().and_then(|w| catalogue_icons.get(&w.to_lowercase())).and_then(|cid| app.apps.icons.get(ui.ctx(), cid)));
        match tex {
            Some(t) => {
                p.image(t.id(), icon, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(appear));
            }
            None => {
                let base = crate::pages::apps::monogram_color(&a.name);
                p.rect_filled(icon, corner(8.0), mix(base, pal.background, if pal.dark { 0.15 } else { 0.0 }));
                p.text(icon.center(), Align2::CENTER_CENTER, crate::pages::apps::monogram(&a.name), semibold(12.5), Color32::WHITE);
            }
        }
        // Name, then publisher · version · how it uninstalls.
        let text_w = cols.0 - 120.0 - (r.left() + 90.0);
        let name = one_line(ui, &a.name, semibold(14.0), if can { pal.text } else { pal.muted }, text_w.max(80.0));
        p.galley(pos2(r.left() + 90.0, r.top() + 11.0), name, pal.text);
        let mut sub = Vec::new();
        if !a.publisher.is_empty() {
            sub.push(a.publisher.clone());
        }
        if !a.version.is_empty() {
            sub.push(a.version.clone());
        }
        let g = one_line(ui, &sub.join(" · "), regular(12.0), pal.muted, (text_w - 160.0).max(60.0));
        let gw = g.size().x;
        p.galley(pos2(r.left() + 90.0, r.top() + 31.0), g, pal.muted);
        let mut x = r.left() + 100.0 + gw;
        let cy = r.top() + 38.0;
        let kind = if a.cannot_remove { "Can't uninstall" } else { a.installer.label() };
        x += pill(ui, &p, pos2(x, cy), kind, if a.cannot_remove { pal.faint } else { pal.muted }, &pal) + 6.0;
        if a.winget_id.is_some() {
            pill(ui, &p, pos2(x, cy), "winget", pal.accent, &pal);
        }
        // Columns.
        let size = match (a.size, a.reported_size) {
            (Some(s), _) => format::bytes(s),
            (None, Some(s)) => format!("~{}", format::bytes(s)),
            _ => "-".into(),
        };
        p.text(pos2(cols.0, r.center().y), Align2::RIGHT_CENTER, size, semibold(13.5), pal.text);
        p.text(pos2(cols.1, r.center().y), Align2::RIGHT_CENTER, date(a.installed), regular(12.5), pal.muted);
        p.text(pos2(cols.2, r.center().y), Align2::RIGHT_CENTER, if last_used_known { ago(a.last_used) } else { "-".into() }, regular(12.5), pal.muted);
        if resp.hovered() {
            let mut tip = Vec::new();
            if let Some(l) = &a.install_location {
                tip.push(l.display().to_string());
            }
            if a.size.is_none() && a.reported_size.is_some() {
                tip.push("Size as reported by its installer (the folder couldn't be measured)".into());
            }
            if let Some(w) = &a.winget_id {
                tip.push(format!("winget id: {w}"));
            }
            if !tip.is_empty() {
                resp.on_hover_text(tip.join("\n"));
            }
        }
    }
    for id in toggles {
        if !app.uninstaller.selected.remove(&id) {
            app.uninstaller.selected.insert(id);
        }
    }
}

fn columns(right: f32) -> (f32, f32, f32) {
    (right - 250.0, right - 128.0, right - 12.0)
}

fn running_card(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let Some((label, frac, kind)) = app.jobs.iter().find(|j| matches!(j.kind, JobKind::Uninstall | JobKind::Leftovers | JobKind::UninstallList)).map(|j| (j.task.label.clone(), j.task.fraction, j.kind)) else { return };
    if kind == JobKind::UninstallList && app.uninstaller.apps.is_none() {
        // The skeleton list says it already; just the label.
        ui::para(ui, &label, 12.5, pal.muted);
        ui.add_space(10.0);
        return;
    }
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            crate::ui::sidebar::spinner(ui.painter(), r.center(), 9.0, pal.accent, now, reduced);
            let title = match kind {
                JobKind::Uninstall => "Uninstalling…",
                JobKind::Leftovers => "Removing leftovers…",
                _ => "Refreshing the list…",
            };
            ui.label(egui::RichText::new(title).font(semibold(15.0)).color(pal.text));
            if kind == JobKind::Uninstall {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(ui, &pal, "Stop after this app", Kind::Ghost, true).clicked() {
                        if let Some(j) = app.jobs.iter().find(|j| j.kind == JobKind::Uninstall) {
                            j.task.cancel();
                        }
                    }
                });
            }
        });
        ui.add_space(10.0);
        crate::pages::cleaner::progress_bar(ui, &pal, "un-progress", frac, now, reduced);
        ui.add_space(6.0);
        para(ui, &label, 12.5, pal.muted);
    });
    ui.add_space(10.0);
}

fn outcome_card(app: &mut ToolApp, ui: &mut Ui) {
    let pal = app.look.pal.clone();
    let Some((outcomes, dry)) = app.uninstaller.outcomes.clone() else { return };
    let mut dismiss = false;
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(if dry { "Dry run: what would happen" } else { "Finished" }).font(semibold(15.0)).color(pal.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                dismiss = button(ui, &pal, "Dismiss", Kind::Ghost, true).clicked();
            });
        });
        ui.add_space(6.0);
        for (name, o) in &outcomes {
            let (icon, col, text) = match o {
                Outcome::Removed { restart_needed: false } => (Glyph::Check, pal.success, "Uninstalled".to_string()),
                Outcome::Removed { restart_needed: true } => (Glyph::Check, pal.success, "Uninstalled; restart Windows to finish".to_string()),
                Outcome::StillListed => (Glyph::Warn, AMBER, "Still installed (the uninstaller was cancelled, or needs a restart)".to_string()),
                Outcome::Failed(e) => (Glyph::Close, pal.danger, e.clone()),
                Outcome::WouldRun(cmd) => (Glyph::Flask, pal.accent, format!("Would run {cmd}")),
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                crate::ui::glyph(ui.painter(), icon, r.center(), 12.0, col);
                ui.label(egui::RichText::new(name).font(semibold(13.0)).color(pal.text));
                para(ui, &text, 12.5, pal.muted);
            });
        }
    });
    ui.add_space(10.0);
    if dismiss {
        app.uninstaller.outcomes = None;
    }
}

fn leftovers_card(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    if let Some(rm) = app.uninstaller.removed.clone() {
        if let Some(b) = &rm.backup {
            let text = format!("Registry backup: {}", b.display());
            if ui::banner(ui, &pal, Glyph::Restore, pal.accent, "Leftovers removed", &text, Some("Dismiss")) {
                app.uninstaller.removed = None;
            }
            ui.add_space(10.0);
        }
    }
    if app.uninstaller.leftovers.is_empty() {
        return;
    }
    let busy = app.busy(JobKind::Leftovers);
    let mut remove = false;
    let mut skip = false;
    card(ui, &pal, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Left behind").font(semibold(15.0)).color(pal.text));
                let sub = if app.uninstaller.leftovers_dry { "Dry run: the apps are still installed, so this is what would be looked at afterwards." } else { "Ticked: clearly the app's. Unticked: may hold your settings or saves; tick them if you're sure." };
                para(ui, sub, 12.5, pal.muted);
            });
        });
        ui.add_space(8.0);
        for gi in 0..app.uninstaller.leftovers.len() {
            let g = app.uninstaller.leftovers[gi].clone();
            ui.label(egui::RichText::new(&g.app).font(semibold(13.0)).color(pal.text));
            ui.add_space(2.0);
            for (li, l) in g.items.iter().enumerate() {
                let w = ui.available_width();
                let (r, resp) = ui.allocate_exact_size(vec2(w, 38.0), Sense::click());
                let on = app.uninstaller.leftovers[gi].picked[li];
                let cb = Rect::from_center_size(pos2(r.left() + 10.0, r.center().y), vec2(18.0, 18.0));
                let mut flip = checkbox_at(ui, &pal, cb, Id::unique(("lo", gi, li)), on, reduced);
                flip |= resp.clicked();
                if flip {
                    app.uninstaller.leftovers[gi].picked[li] = !on;
                }
                let p = ui.painter();
                let icon = match l.what {
                    What::Key { .. } => Glyph::Gear,
                    What::Shortcut(_) => Glyph::Rocket,
                    What::Folder(_) => Glyph::Folder,
                };
                crate::ui::glyph(p, icon, pos2(r.left() + 36.0, r.top() + 12.0), 12.0, pal.muted);
                let g1 = one_line(ui, &l.label(), egui::FontId::monospace(11.5), pal.text, w - 160.0);
                p.galley(pos2(r.left() + 50.0, r.top() + 4.0), g1, pal.text);
                p.text(pos2(r.left() + 50.0, r.top() + 27.0), Align2::LEFT_CENTER, &l.reason, regular(11.5), pal.muted);
                if l.bytes > 0 {
                    p.text(pos2(r.right() - 4.0, r.top() + 12.0), Align2::RIGHT_CENTER, format::bytes(l.bytes), semibold(12.5), pal.text);
                }
            }
            ui.add_space(6.0);
        }
        ui.add_space(4.0);
        let picked: usize = app.uninstaller.leftovers.iter().map(|g| g.picked.iter().filter(|&&p| p).count()).sum();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let label = if picked == 0 { "Remove selected".to_string() } else { format!("Remove selected ({picked})") };
            remove = button_icon(ui, &pal, Some(Glyph::Trash), &label, Kind::Primary, picked > 0 && !busy).clicked();
            skip = button(ui, &pal, "Keep them", Kind::Ghost, !busy).clicked();
        });
    });
    ui.add_space(10.0);
    if remove {
        app.ask_remove_leftovers(now);
    }
    if skip {
        app.uninstaller.leftovers.clear();
    }
}
