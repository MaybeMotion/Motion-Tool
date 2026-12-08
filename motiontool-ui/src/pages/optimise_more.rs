//! The Optimise sections beside the tweak list: power plans, DNS (with a
//! latency test), Windows Update modes, Windows features + fixes, and the
//! before/after benchmark.

use eframe::egui::{self, pos2, vec2, Align2, Rect, Sense, Stroke, Ui};
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::bench::{self, Run};
use motiontool_core::dns::{self, Adapter, Latency, PROVIDERS};
use motiontool_core::history::{Action, DiffLine, Engine};
use motiontool_core::power::{self, Scheme};
use motiontool_core::system::WindowsSystem;
use motiontool_core::tweaks::{Group, State};
use motiontool_core::{fixes, format, task};

use crate::app::{Job, JobKind, JobResult, ToolApp};
use crate::ui::dialog::{Dialog, DialogKind};
use crate::ui::toast::ToastKind;
use crate::ui::{self, button, button_icon, card, corner, item_badges, para, pill, section, skeleton, Glyph, Kind, AMBER};

#[derive(Default)]
pub struct MoreState {
    pub plans: Option<Vec<Scheme>>,
    pub plans_error: Option<String>,
    pub adapters: Option<Vec<Adapter>>,
    pub adapters_error: Option<String>,
    /// The adapter whose DNS is shown (GUID).
    pub adapter: Option<String>,
    pub latency: Option<Vec<Latency>>,
    pub runs: Option<Vec<Run>>,
    pub bench_label: String,
    /// Runs picked to compare (up to two).
    pub compare: Vec<u64>,
    pub bench_progress: String,
    /// (fix name, what it did, dry run)
    pub fix_log: Option<(String, Vec<String>, bool)>,
}

impl ToolApp {
    /// After anything changes power plans or DNS, read them again.
    pub fn refresh_optimise_extras(&mut self) {
        if self.optimise.more.plans.is_some() {
            self.start_power_list();
        }
        if self.optimise.more.adapters.is_some() {
            self.start_adapters();
        }
    }

    pub fn start_power_list(&mut self) {
        if self.busy(JobKind::PowerList) {
            return;
        }
        let task = task::spawn("power plans", self.waker(), |_| Ok(JobResult::PowerPlans(power::list()?)));
        self.jobs.push(Job { kind: JobKind::PowerList, task });
    }

    pub fn start_power_add(&mut self, gaming: bool) {
        let dry = self.settings.dry_run;
        let task = task::spawn("power add", self.waker(), move |r| {
            r.progress(None, "Adding the plan…");
            if gaming {
                power::add_gaming(dry)?;
            } else {
                power::add_ultimate(dry)?;
            }
            let name = if gaming { "MotionTool Gaming" } else { "Ultimate Performance" };
            Ok(JobResult::PowerChanged(if dry { format!("Dry run: would add {name}") } else { format!("Added {name}. Switch to it below.") }))
        });
        self.jobs.push(Job { kind: JobKind::PowerChange, task });
    }

    pub fn start_power_remove(&mut self, guid: String, name: String) {
        let dry = self.settings.dry_run;
        let task = task::spawn("power remove", self.waker(), move |_| {
            power::remove(&guid, dry)?;
            Ok(JobResult::PowerChanged(if dry { format!("Dry run: would remove {name}") } else { format!("Removed {name}") }))
        });
        self.jobs.push(Job { kind: JobKind::PowerChange, task });
    }

    /// A preview dialog for a few History steps (switching plan, setting DNS).
    pub fn ask_settings(&mut self, title: &str, source: &str, actions: Vec<Action>, summary: &str, now: f64) {
        let sys = WindowsSystem;
        let lines: Vec<DiffLine> = match Engine::standard(&sys).preview(&actions) {
            Ok(l) => l,
            Err(e) => {
                self.toasts.push(ToastKind::Error, &format!("Couldn't read the current setting: {e}"), now);
                return;
            }
        };
        let changes = lines.iter().filter(|l| !l.unchanged).count();
        let needs_admin = lines.iter().any(|l| l.needs_admin && !l.unchanged);
        let mut d = Dialog::new(DialogKind::Settings { title: title.to_string(), source: source.to_string(), actions }, format!("{title}?"), summary.to_string(), lines, now);
        d.confirm = "Apply".into();
        d.restore_point_available = false;
        d.restore_point = false;
        if changes == 0 {
            d.blocked = Some("It's already set like this.".into());
        } else if needs_admin && !self.elevated {
            d.blocked = Some("This needs admin rights. Restart MotionTool as admin.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_adapters(&mut self) {
        if self.busy(JobKind::Adapters) {
            return;
        }
        let task = task::spawn("adapters", self.waker(), |_| Ok(JobResult::Adapters(dns::adapters()?)));
        self.jobs.push(Job { kind: JobKind::Adapters, task });
    }

    pub fn start_dns_test(&mut self, current: String) {
        let task = task::spawn("dns test", self.waker(), move |r| {
            r.progress(None, "Sending DNS queries…");
            Ok(JobResult::DnsTested(dns::test_all(&current)))
        });
        self.jobs.push(Job { kind: JobKind::DnsTest, task });
    }

    pub fn load_runs(&mut self, now: f64) {
        match bench::load() {
            Ok(s) => self.optimise.more.runs = Some(s.runs),
            Err(e) => {
                self.optimise.more.runs = Some(Vec::new());
                self.toasts.push(ToastKind::Error, &format!("Couldn't read benchmarks.toml: {e}"), now);
            }
        }
    }

    pub fn start_bench(&mut self, label: String) {
        let task = task::spawn("benchmark", self.waker(), move |r| {
            let run = bench::run(&label, |s| r.progress(None, s.to_string()))?;
            Ok(JobResult::BenchDone(run))
        });
        self.jobs.push(Job { kind: JobKind::Bench, task });
    }

    pub fn ask_fix(&mut self, id: &str, now: f64) {
        let Some(f) = fixes::get(id) else { return };
        let lines = f
            .commands
            .iter()
            .map(|c| DiffLine { target: c.to_string(), before: String::new(), after: "runs".into(), unchanged: false, note: Some("Runs once; nothing to undo".into()), needs_admin: true })
            .collect();
        let restart = if f.restart { " Needs a restart afterwards." } else { "" };
        let mut d = Dialog::new(DialogKind::Fix(f.id.to_string()), format!("{}?", f.name), format!("{} Takes: {}.{restart}", f.description, f.duration.to_lowercase()), lines, now);
        d.confirm = "Run".into();
        d.restore_point_available = self.elevated;
        d.restore_point = self.elevated && self.settings.auto_restore_point;
        if !self.elevated && !self.settings.dry_run {
            d.blocked = Some("Fixes need admin rights. Restart MotionTool as admin.".into());
        }
        self.dialog = Some(d);
    }

    pub fn start_fix(&mut self, id: String, restore_first: bool) {
        let dry = self.settings.dry_run;
        let task = task::spawn("fix", self.waker(), move |r| {
            let name = fixes::get(&id).map(|f| f.name).unwrap_or("Fix").to_string();
            if restore_first {
                r.progress(None, "Creating a restore point first…");
                motiontool_core::restore::create(&format!("Before {name}"), dry)?;
            }
            let log = fixes::run(&id, dry, |s| r.progress(None, s.to_string()))?;
            Ok(JobResult::FixDone { name, log, dry_run: dry })
        });
        self.jobs.push(Job { kind: JobKind::Fix, task });
    }

    pub fn more_finished(&mut self, result: JobResult, now: f64) {
        let m = &mut self.optimise.more;
        match result {
            JobResult::PowerPlans(p) => {
                m.plans = Some(p);
                m.plans_error = None;
            }
            JobResult::PowerChanged(msg) => {
                self.toasts.push(ToastKind::Success, &msg, now);
                self.start_power_list();
            }
            JobResult::Adapters(a) => {
                if m.adapter.as_ref().is_none_or(|g| !a.iter().any(|x| &x.guid == g)) {
                    m.adapter = a.iter().find(|x| x.up).or(a.first()).map(|x| x.guid.clone());
                }
                m.adapters = Some(a);
                m.adapters_error = None;
            }
            JobResult::DnsTested(l) => {
                let best = dns::recommend(&l).map(|p| p.name);
                m.latency = Some(l);
                self.toasts.push(ToastKind::Success, &match best {
                    Some(b) => format!("Latency test done: {b} is fastest from here"),
                    None => "Latency test done: no provider answered reliably".into(),
                }, now);
            }
            JobResult::BenchDone(run) => {
                m.bench_label.clear();
                m.bench_progress.clear();
                self.toasts.push(ToastKind::Success, &format!("Saved check \"{}\"", run.label), now);
                self.load_runs(now);
                self.optimise.more.compare.clear();
            }
            JobResult::FixDone { name, log, dry_run } => {
                self.toasts.push(ToastKind::Success, &if dry_run { format!("Dry run: {name} would run {}", format::count(log.len(), "command", "commands")) } else { format!("{name} finished") }, now);
                self.optimise.more.fix_log = Some((name, log, dry_run));
            }
            _ => {}
        }
    }
}

fn intro(ui: &mut Ui, pal: &Palette, text: &str) {
    para(ui, text, 13.0, pal.muted);
    ui.add_space(12.0);
}

/// A card row: title, text, optional pills on the right, and a body below.
fn row_card(ui: &mut Ui, pal: &Palette, highlight: f32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(mix(ui::card_fill(pal), pal.accent, 0.08 * highlight))
        .stroke(Stroke::new(1.0, mix(pal.border, pal.accent, 0.55 * highlight)))
        .corner_radius(corner(12.0))
        .inner_margin(egui::Margin { left: 16, right: 16, top: 12, bottom: 12 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    ui.add_space(8.0);
}

fn loading(ui: &mut Ui, pal: &Palette, now: f64, reduced: bool) {
    for _ in 0..3 {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::hover());
        skeleton(ui.painter(), r.shrink2(vec2(0.0, 4.0)), pal, now, reduced);
    }
}

// ---------------------------------------------------------------- power

pub fn power(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    if app.optimise.more.plans.is_none() && !app.busy(JobKind::PowerList) && app.optimise.more.plans_error.is_none() {
        app.start_power_list();
    }
    intro(ui, &pal, "Which power plan Windows uses. Switching plan is recorded in History, so Undo puts the previous one back. The Gaming tab's USB-suspend and core-parking tweaks change whichever plan is active.");
    let plans = app.optimise.more.plans.clone();
    let busy = app.busy(JobKind::PowerChange) || app.busy(JobKind::Apply);
    let has = |g: &str| plans.as_ref().is_some_and(|p| p.iter().any(|s| s.guid == g));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let ultimate = has(power::MT_ULTIMATE) || has(power::ULTIMATE_TEMPLATE);
        if button_icon(ui, &pal, Some(Glyph::Bolt), if ultimate { "Ultimate Performance added" } else { "Add Ultimate Performance" }, Kind::Secondary, !ultimate && !busy && plans.is_some()).clicked() {
            app.start_power_add(false);
        }
        let gaming = has(power::MT_GAMING);
        if button_icon(ui, &pal, Some(Glyph::Rocket), if gaming { "Refresh MotionTool Gaming" } else { "Add MotionTool Gaming plan" }, Kind::Secondary, !busy && plans.is_some())
            .on_hover_text("High performance with all cores unparked, USB and PCIe power saving off, and no sleep when plugged in")
            .clicked()
        {
            app.start_power_add(true);
        }
        let on_balanced = plans.as_ref().is_some_and(|p| p.iter().any(|s| s.active && s.guid == power::BALANCED));
        if button(ui, &pal, "Back to Balanced", Kind::Ghost, !on_balanced && !busy && has(power::BALANCED)).clicked() {
            app.ask_settings("Switch to Balanced", "power", vec![power::activate_action(power::BALANCED)], "Windows' default plan. Recorded in History.", now);
        }
    });
    ui.add_space(10.0);
    if let Some(e) = &app.optimise.more.plans_error {
        ui::banner(ui, &pal, Glyph::Warn, pal.danger, "Couldn't read the power plans", e, None);
        return;
    }
    let Some(plans) = plans else {
        loading(ui, &pal, now, app.reduced());
        return;
    };
    for s in &plans {
        let mut switch = false;
        let mut remove = false;
        row_card(ui, &pal, if s.active { 1.0 } else { 0.0 }, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 200.0).max(200.0));
                    ui.label(egui::RichText::new(&s.name).font(semibold(14.5)).color(pal.text));
                    let blurb = s.blurb();
                    if !blurb.is_empty() {
                        ui.add_space(2.0);
                        para(ui, blurb, 12.5, pal.muted);
                    }
                    if s.guid == power::MT_GAMING {
                        ui.add_space(4.0);
                        let list: Vec<&str> = power::GAMING_SETTINGS.iter().map(|g| g.3).collect();
                        para(ui, &list.join(" · "), 12.0, pal.muted);
                    }
                    if s.added_by_motiontool() {
                        ui.add_space(6.0);
                        let (r, _) = ui.allocate_exact_size(vec2(160.0, 20.0), Sense::hover());
                        pill(ui, ui.painter(), pos2(r.left(), r.center().y), "Added by MotionTool", pal.accent, &pal);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if s.active {
                        let (r, _) = ui.allocate_exact_size(vec2(70.0, 22.0), Sense::hover());
                        pill(ui, ui.painter(), pos2(r.left(), r.center().y), "Active", pal.success, &pal);
                    } else {
                        switch = button(ui, &pal, "Switch to", Kind::Secondary, !busy).clicked();
                        if s.added_by_motiontool() {
                            remove = button(ui, &pal, "Remove", Kind::Ghost, !busy).clicked();
                        }
                    }
                });
            });
        });
        if switch {
            app.ask_settings(&format!("Switch to {}", s.name), "power", vec![power::activate_action(&s.guid)], "Recorded in History: Undo switches back to the plan you're on now.", now);
        }
        if remove {
            app.start_power_remove(s.guid.clone(), s.name.clone());
        }
    }
    para(ui, "On a laptop running on battery, Balanced is the right plan: the others trade battery life and heat for small latency gains.", 12.5, pal.muted);
}

// ---------------------------------------------------------------- DNS

pub fn dns(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    if app.optimise.more.adapters.is_none() && !app.busy(JobKind::Adapters) && app.optimise.more.adapters_error.is_none() {
        app.start_adapters();
    }
    intro(ui, &pal, "Which DNS servers turn names into addresses. A faster one makes every new site and game server lookup quicker. Changes are recorded in History. Only IPv4 DNS is changed; IPv6 stays automatic.");
    if let Some(e) = &app.optimise.more.adapters_error {
        ui::banner(ui, &pal, Glyph::Warn, pal.danger, "Couldn't read the network adapters", e, None);
        return;
    }
    let Some(adapters) = app.optimise.more.adapters.clone() else {
        loading(ui, &pal, now, app.reduced());
        return;
    };
    let shown: Vec<&Adapter> = adapters.iter().filter(|a| a.up).collect();
    if shown.is_empty() {
        card(ui, &pal, |ui| para(ui, "No connected network adapter.", 13.5, pal.muted));
        return;
    }
    section(ui, &pal, "Adapter");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for a in &shown {
            let on = app.optimise.more.adapter.as_deref() == Some(&a.guid);
            if button(ui, &pal, &a.alias, if on { Kind::Primary } else { Kind::Secondary }, true).on_hover_text(&a.description).clicked() {
                app.optimise.more.adapter = Some(a.guid.clone());
            }
        }
    });
    let Some(adapter) = shown.iter().find(|a| Some(&a.guid) == app.optimise.more.adapter.as_ref()).copied().or(shown.first().copied()) else { return };
    ui.add_space(6.0);
    let now_text = if adapter.static_dns.is_empty() {
        format!("Using automatic DNS from the router: {}", if adapter.dhcp_dns.is_empty() { "none reported".into() } else { dns::describe(&adapter.dhcp_dns) })
    } else {
        format!("Using {}", dns::describe(&adapter.static_dns))
    };
    para(ui, &format!("{}  ·  {now_text}", adapter.description), 12.5, pal.muted);
    ui.add_space(10.0);

    let testing = app.busy(JobKind::DnsTest);
    ui.horizontal(|ui| {
        if button_icon(ui, &pal, Some(Glyph::Clock), if testing { "Testing…" } else { "Test latency" }, Kind::Primary, !testing).on_hover_text("Sends a dozen DNS lookups to each provider from this PC and times the answers").clicked() {
            app.start_dns_test(adapter.in_use());
        }
        if app.optimise.more.latency.is_none() {
            para(ui, "Finds the fastest provider from where you are.", 12.5, pal.muted);
        }
    });
    ui.add_space(10.0);

    let lat = app.optimise.more.latency.clone();
    let best = lat.as_deref().and_then(dns::recommend).map(|p| p.id);
    let slowest = lat.as_ref().and_then(|l| l.iter().filter_map(|x| x.median_ms).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))).unwrap_or(1.0);
    let in_use = adapter.static_dns.clone();
    let busy = app.busy(JobKind::Apply) || app.busy(JobKind::Undo);
    let mut pick: Option<(String, String)> = None;

    // Automatic first, then the providers (fastest first once tested).
    let mut order: Vec<Option<&dns::Provider>> = vec![None];
    let mut provs: Vec<&dns::Provider> = PROVIDERS.iter().collect();
    if let Some(l) = &lat {
        provs.sort_by(|a, b| {
            let ms = |p: &dns::Provider| l.iter().find(|x| x.server == p.servers[0]).and_then(|x| x.median_ms).unwrap_or(f64::MAX);
            ms(a).total_cmp(&ms(b))
        });
    }
    order.extend(provs.into_iter().map(Some));
    for p in order {
        let (name, servers, blurb) = match p {
            None => ("Automatic (DHCP)".to_string(), String::new(), "Whatever your router or ISP hands out. Windows' default."),
            Some(p) => (p.name.to_string(), p.servers.join(","), p.blurb),
        };
        let current = dns::describe(&in_use) == dns::describe(&servers) || (servers.is_empty() && in_use.is_empty());
        let result = p.and_then(|p| lat.as_ref().and_then(|l| l.iter().find(|x| x.server == p.servers[0]).cloned()));
        row_card(ui, &pal, if current { 1.0 } else { 0.0 }, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 300.0).max(200.0));
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&name).font(semibold(14.5)).color(pal.text));
                        if !servers.is_empty() {
                            ui.label(egui::RichText::new(servers.replace(',', ", ")).font(egui::FontId::monospace(11.5)).color(pal.muted));
                        }
                    });
                    ui.add_space(2.0);
                    para(ui, blurb, 12.5, pal.muted);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if current {
                        let (r, _) = ui.allocate_exact_size(vec2(64.0, 22.0), Sense::hover());
                        pill(ui, ui.painter(), pos2(r.left(), r.center().y), "In use", pal.success, &pal);
                    } else if button(ui, &pal, "Use", Kind::Secondary, !busy).clicked() {
                        pick = Some((name.clone(), servers.clone()));
                    }
                    if let Some(r) = &result {
                        ui.add_space(10.0);
                        let (area, _) = ui.allocate_exact_size(vec2(170.0, 26.0), Sense::hover());
                        let p = ui.painter();
                        match r.median_ms {
                            Some(ms) => {
                                let frac = (ms / slowest).clamp(0.05, 1.0) as f32;
                                let track = Rect::from_min_size(pos2(area.left(), area.center().y + 6.0), vec2(area.width() - 60.0, 4.0));
                                p.rect_filled(track, corner(2.0), pal.text.gamma_multiply(0.08));
                                let col = if Some(r.server.as_str()) == best.and_then(dns::provider).map(|p| p.servers[0]) { pal.success } else { pal.accent };
                                p.rect_filled(Rect::from_min_size(track.min, vec2(track.width() * frac, 4.0)), corner(2.0), col);
                                p.text(pos2(area.right(), area.center().y), Align2::RIGHT_CENTER, format!("{ms:.0} ms"), semibold(13.0), pal.text);
                                if best.is_some_and(|b| dns::provider(b).map(|x| x.servers[0]) == Some(r.server.as_str())) {
                                    pill(ui, p, pos2(track.left(), area.top() + 6.0), "Fastest", pal.success, &pal);
                                }
                            }
                            None => {
                                p.text(pos2(area.right(), area.center().y), Align2::RIGHT_CENTER, "no answer", regular(12.5), pal.danger);
                            }
                        }
                    }
                });
            });
        });
    }
    if let Some((name, servers)) = pick {
        let a = adapter.clone();
        app.ask_settings(&format!("Use {name} on {}", a.alias), "dns", vec![dns::set_action(&a, &servers)], "Recorded in History: Undo puts the previous DNS servers back. The DNS cache is cleared so it takes effect at once.", now);
    }
    if let Some(l) = &lat {
        let current_only: Vec<&Latency> = l.iter().filter(|x| x.label.starts_with("Current")).collect();
        for c in current_only {
            para(ui, &format!("{}: {}", c.label, c.median_ms.map_or("no answer".into(), |m| format!("{m:.0} ms"))), 12.5, pal.muted);
        }
    }
}

// ---------------------------------------------------------------- updates

pub fn updates(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    intro(ui, &pal, "How Windows Update behaves. Pick one; switching is recorded in History like any tweak.");
    let modes: Vec<_> = app.optimise.catalogue.in_group(Group::Updates).cloned().collect();
    let states = app.optimise.states.clone();
    let busy = app.busy(JobKind::Tweaks) || app.busy(JobKind::Undo);
    let mut choose: Option<String> = None;
    for t in &modes {
        let st = states.as_ref().and_then(|s| s.get(&t.id).copied());
        let current = st == Some(State::Applied);
        row_card(ui, &pal, if current { 1.0 } else { 0.0 }, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 150.0).max(200.0));
                    ui.label(egui::RichText::new(&t.name).font(semibold(15.0)).color(pal.text));
                    ui.add_space(2.0);
                    para(ui, &t.description, 12.5, pal.muted);
                    if let Some(n) = &t.note {
                        ui.add_space(3.0);
                        para(ui, n, 12.0, if t.reduces_security { pal.danger } else { AMBER });
                    }
                    ui.add_space(8.0);
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                    item_badges(ui, ui.painter(), pos2(r.left(), r.center().y), &pal, t.risk, true, t.reduces_security, t.evidence);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match st {
                    None => skeleton(ui.painter(), Rect::from_min_size(ui.cursor().min, vec2(80.0, 20.0)), &pal, now, app.reduced()),
                    Some(State::Applied) => {
                        let (r, _) = ui.allocate_exact_size(vec2(72.0, 22.0), Sense::hover());
                        pill(ui, ui.painter(), pos2(r.left(), r.center().y), "Current", pal.success, &pal);
                    }
                    Some(_) => {
                        let kind = if t.reduces_security { Kind::Danger } else { Kind::Secondary };
                        if button(ui, &pal, "Use this", kind, !busy).clicked() {
                            choose = Some(t.id.clone());
                        }
                    }
                });
            });
        });
    }
    if let Some(id) = choose {
        // Back to Default after MotionTool set a mode: undoing it restores
        // exactly what was there, services included.
        let mine: Vec<u64> = app.optimise.catalogue.alternatives(&id).iter().filter_map(|t| app.optimise.undoable.get(&t.id).copied()).collect();
        if id == "updates-default" && !mine.is_empty() {
            app.ask_undo(mine, now);
        } else {
            app.ask_tweaks(vec![id], now);
        }
    }
}

// ---------------------------------------------------------------- features and fixes

pub fn features_intro(app: &mut ToolApp, ui: &mut Ui) {
    let pal = app.look.pal.clone();
    intro(ui, &pal, "Optional parts of Windows and boot options. Turning one on is recorded in History; Undo turns it off again. Reading their state needs admin.");
}

pub fn fixes(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    ui.add_space(10.0);
    section(ui, &pal, "Fixes");
    para(ui, "One-off repairs. They put Windows components back to a clean state, so there's nothing to undo; a restore point is offered first.", 12.5, pal.muted);
    ui.add_space(8.0);
    let busy = app.busy(JobKind::Fix);
    let mut run = None;
    for f in fixes::FIXES {
        row_card(ui, &pal, 0.0, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 120.0).max(200.0));
                    ui.label(egui::RichText::new(f.name).font(semibold(14.5)).color(pal.text));
                    ui.add_space(2.0);
                    para(ui, f.description, 12.5, pal.muted);
                    ui.add_space(6.0);
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                    let p = ui.painter();
                    let mut x = r.left();
                    x += pill(ui, p, pos2(x, r.center().y), f.risk.label(), ui::risk_color(f.risk, &pal), &pal) + 6.0;
                    x += pill(ui, p, pos2(x, r.center().y), f.duration, pal.muted, &pal) + 6.0;
                    if f.restart {
                        pill(ui, p, pos2(x, r.center().y), "Restart to apply", pal.muted, &pal);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(ui, &pal, "Run…", Kind::Secondary, !busy).clicked() {
                        run = Some(f.id);
                    }
                });
            });
        });
    }
    if let Some(id) = run {
        app.ask_fix(id, now);
    }
    if busy {
        para(ui, "Running… you can keep using MotionTool.", 12.5, pal.accent);
    }
    if let Some((name, log, dry)) = app.optimise.more.fix_log.clone() {
        card(ui, &pal, |ui| {
            ui.label(egui::RichText::new(format!("{name}{}", if dry { " (dry run)" } else { "" })).font(semibold(14.0)).color(pal.text));
            ui.add_space(4.0);
            for l in &log {
                ui.label(egui::RichText::new(l).font(egui::FontId::monospace(11.5)).color(pal.muted));
            }
        });
        ui.add_space(8.0);
    }
    ui.add_space(6.0);
    section(ui, &pal, "Classic control panels");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for (name, _, _) in fixes::PANELS {
            if button(ui, &pal, name, Kind::Secondary, true).clicked() {
                if let Err(e) = fixes::open_panel(name) {
                    app.toasts.push(ToastKind::Error, &format!("Couldn't open {name}: {e}"), now);
                }
            }
        }
    });
}

// ---------------------------------------------------------------- benchmark

pub fn benchmark(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    if app.optimise.more.runs.is_none() {
        app.load_runs(now);
    }
    intro(
        ui,
        &pal,
        "A quick check to run before and after changing things, so you see real differences rather than hoping. It reads Windows' own boot log, samples how much CPU time goes to drivers (DPC and interrupt time) for 5 seconds, counts startup apps and processes, and measures RAM in use and DNS latency. For a fair comparison, run both checks the same way: a few minutes after a restart, with the same apps open.",
    );
    let running = app.busy(JobKind::Bench);
    ui.horizontal(|ui| {
        let frame = egui::Frame::new()
            .fill(pal.text.gamma_multiply(0.05))
            .stroke(Stroke::new(1.0, pal.border))
            .corner_radius(corner(9.0))
            .inner_margin(egui::Margin { left: 12, right: 12, top: 7, bottom: 7 });
        frame.show(ui, |ui| {
            ui.add(egui::TextEdit::singleline(&mut app.optimise.more.bench_label).hint_text("Name, e.g. Before").frame(egui::Frame::NONE).desired_width(220.0).font(regular(13.0)));
        });
        let label = if app.optimise.more.bench_label.trim().is_empty() {
            if app.optimise.more.runs.as_ref().is_some_and(|r| r.is_empty()) { "Before".to_string() } else { "After".to_string() }
        } else {
            app.optimise.more.bench_label.trim().to_string()
        };
        if button_icon(ui, &pal, Some(Glyph::Clock), if running { "Measuring…" } else { "Run check" }, Kind::Primary, !running).clicked() {
            app.start_bench(label);
        }
        if running {
            let p = app.jobs.iter().find(|j| j.kind == JobKind::Bench).map(|j| j.task.label.clone()).unwrap_or_default();
            para(ui, &p, 12.5, pal.muted);
        }
    });
    ui.add_space(12.0);
    let runs = app.optimise.more.runs.clone().unwrap_or_default();
    if runs.is_empty() {
        card(ui, &pal, |ui| {
            para(ui, "No checks yet. Run one now, apply a preset or power plan, restart, then run another to compare.", 13.0, pal.muted);
        });
        return;
    }
    // Compare the two picked, or the last two.
    let pick: Vec<&Run> = {
        let c = &app.optimise.more.compare;
        let chosen: Vec<&Run> = runs.iter().filter(|r| c.contains(&r.id)).collect();
        if chosen.len() == 2 {
            chosen
        } else {
            runs.iter().rev().take(2).rev().collect()
        }
    };
    if pick.len() == 2 {
        let (a, b) = (pick[0], pick[1]);
        section(ui, &pal, "Comparison");
        card(ui, &pal, |ui| {
            egui::Grid::new("bench-cmp").num_columns(4).spacing(vec2(28.0, 8.0)).show(ui, |ui| {
                ui.label(egui::RichText::new("").font(semibold(12.5)));
                ui.label(egui::RichText::new(&a.label).font(semibold(12.5)).color(pal.muted));
                ui.label(egui::RichText::new(&b.label).font(semibold(12.5)).color(pal.muted));
                ui.label("");
                ui.end_row();
                for (name, x, y, better) in bench::compare(a, b) {
                    ui.label(egui::RichText::new(name).font(regular(13.0)).color(pal.text));
                    ui.label(egui::RichText::new(x).font(regular(13.0)).color(pal.muted));
                    ui.label(egui::RichText::new(y).font(semibold(13.0)).color(pal.text));
                    let (t, c) = match better {
                        Some(true) => ("better", pal.success),
                        Some(false) => ("worse", pal.danger),
                        None => ("", pal.muted),
                    };
                    ui.label(egui::RichText::new(t).font(semibold(12.0)).color(c));
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            para(ui, "Small changes in RAM, processes and DPC time are normal run to run. Look for consistent differences.", 12.0, pal.muted);
        });
        ui.add_space(8.0);
    }
    section(ui, &pal, "Checks");
    let mut remove = None;
    let mut toggle = None;
    for r in runs.iter().rev() {
        let picked = app.optimise.more.compare.contains(&r.id);
        row_card(ui, &pal, if picked { 1.0 } else { 0.0 }, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 190.0).max(200.0));
                    let when = chrono::DateTime::parse_from_rfc3339(&r.time).map(|t| t.format("%d %b %Y, %H:%M").to_string()).unwrap_or_else(|_| r.time.clone());
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(&r.label).font(semibold(14.5)).color(pal.text));
                        ui.label(egui::RichText::new(when).font(regular(12.0)).color(pal.muted));
                    });
                    let boot = r.boot_ms.map_or("boot –".into(), |b| format!("boot {:.1} s", b as f64 / 1000.0));
                    let dpc = r.dpc_pct.map_or("DPC –".into(), |d| format!("DPC {d:.2}%"));
                    let dns = r.dns_ms.map_or("DNS –".into(), |d| format!("DNS {d:.0} ms"));
                    para(ui, &format!("{boot} · {dpc} · {} startup apps · {:.1} GB RAM · {} processes · {dns}", r.startup_apps, r.ram_used_mb as f64 / 1024.0, r.processes), 12.5, pal.muted);
                    for n in &r.notes {
                        para(ui, n, 12.0, AMBER);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(ui, &pal, "Remove", Kind::Ghost, true).clicked() {
                        remove = Some(r.id);
                    }
                    if button(ui, &pal, if picked { "Comparing" } else { "Compare" }, if picked { Kind::Primary } else { Kind::Secondary }, true).clicked() {
                        toggle = Some(r.id);
                    }
                });
            });
        });
    }
    if let Some(id) = toggle {
        let c = &mut app.optimise.more.compare;
        if let Some(i) = c.iter().position(|x| *x == id) {
            c.remove(i);
        } else {
            if c.len() == 2 {
                c.remove(0);
            }
            c.push(id);
        }
    }
    if let Some(id) = remove {
        if let Err(e) = bench::delete(id) {
            app.toasts.push(ToastKind::Error, &format!("Couldn't remove it: {e}"), now);
        }
        app.optimise.more.compare.retain(|x| *x != id);
        app.load_runs(now);
    }
}
