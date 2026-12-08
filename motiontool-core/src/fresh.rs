//! The Fresh Install wizard's run, shared by the app and the CLI:
//! restore point → runtimes → apps → optimise → clean → summary.
//!
//! [`prepare`] only reads (what's installed, graphics cards, cleaner items);
//! [`Plan::new`] turns a profile into exactly what will happen, so it can be
//! reviewed; [`run`] does it, one step after another, honouring dry run and
//! cancel. Every setting change is its own History entry, so it can be undone.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::apps::engine::{self, Job, Op, Stage, Summary};
use crate::apps::{AppEntry, Catalogue};
use crate::cleaner::{self, Rule};
use crate::history::Engine;
use crate::profile::{Look, Profile};
use crate::safety::Guard;
use crate::system::{Hive, RegValue, System, WindowsSystem};
use crate::{dns, gpu, power, restore, tweaks, Error, Result};

/// Runtimes games and apps expect, all from Microsoft through winget
/// (every id checked with `winget show -e -s winget` on 2026-12-06).
pub const RUNTIMES: &[(&str, &str, &str)] = &[
    ("vcredist-2015-x64", "Visual C++ 2015–2022 (x64)", "Microsoft.VCRedist.2015+.x64"),
    ("vcredist-2015-x86", "Visual C++ 2015–2022 (x86)", "Microsoft.VCRedist.2015+.x86"),
    ("vcredist-2013-x64", "Visual C++ 2013 (x64)", "Microsoft.VCRedist.2013.x64"),
    ("vcredist-2013-x86", "Visual C++ 2013 (x86)", "Microsoft.VCRedist.2013.x86"),
    ("vcredist-2012-x64", "Visual C++ 2012 (x64)", "Microsoft.VCRedist.2012.x64"),
    ("vcredist-2012-x86", "Visual C++ 2012 (x86)", "Microsoft.VCRedist.2012.x86"),
    ("vcredist-2010-x64", "Visual C++ 2010 (x64)", "Microsoft.VCRedist.2010.x64"),
    ("vcredist-2010-x86", "Visual C++ 2010 (x86)", "Microsoft.VCRedist.2010.x86"),
    ("vcredist-2008-x64", "Visual C++ 2008 (x64)", "Microsoft.VCRedist.2008.x64"),
    ("vcredist-2008-x86", "Visual C++ 2008 (x86)", "Microsoft.VCRedist.2008.x86"),
    ("vcredist-2005-x64", "Visual C++ 2005 (x64)", "Microsoft.VCRedist.2005.x64"),
    ("vcredist-2005-x86", "Visual C++ 2005 (x86)", "Microsoft.VCRedist.2005.x86"),
    ("directx", "DirectX End-User Runtime", "Microsoft.DirectX"),
    ("dotnet-desktop-8", ".NET Desktop Runtime 8", "Microsoft.DotNet.DesktopRuntime.8"),
    ("dotnet-desktop-9", ".NET Desktop Runtime 9", "Microsoft.DotNet.DesktopRuntime.9"),
    ("dotnet-desktop-10", ".NET Desktop Runtime 10", "Microsoft.DotNet.DesktopRuntime.10"),
    ("webview2", "Microsoft Edge WebView2", "Microsoft.EdgeWebView2Runtime"),
];

pub fn runtime_entries() -> Vec<AppEntry> {
    RUNTIMES
        .iter()
        .map(|(id, name, winget)| AppEntry {
            id: (*id).into(),
            name: (*name).into(),
            category: "Runtimes".into(),
            description: String::new(),
            open_source: false,
            icon: None,
            homepage: None,
            winget: Some((*winget).into()),
            detect_name: None,
            note: None,
            needs_url: false,
            fallback: None,
            custom: false,
        })
        .collect()
}

fn squash(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether an "Apps & features" name is this Visual C++ runtime.
pub fn vc_matches(display: &str, year: &str, x64: bool) -> bool {
    let n = squash(display);
    if !n.contains("visual c++") || !n.contains("redistributable") {
        return false;
    }
    let year_ok = if year == "2015" {
        ["v14", "2015", "2017", "2019", "2022"].iter().any(|y| n.contains(y))
    } else {
        n.contains(&format!("visual c++ {year}"))
    };
    let is_x64 = n.contains("x64") || n.contains("amd64");
    year_ok && (is_x64 == x64)
}

/// Which runtimes are already on this PC.
pub fn installed_runtimes(sys: &dyn System, arp: &HashMap<String, String>, windir: &std::path::Path) -> HashSet<String> {
    let mut out = HashSet::new();
    for (id, _, _) in RUNTIMES {
        let have = if let Some(rest) = id.strip_prefix("vcredist-") {
            let (year, arch) = rest.split_once('-').unwrap_or((rest, "x64"));
            arp.keys().any(|n| vc_matches(n, year, arch == "x64"))
        } else if let Some(v) = id.strip_prefix("dotnet-desktop-") {
            let want = format!("microsoft windows desktop runtime - {v}.");
            arp.keys().any(|n| squash(n).starts_with(&want) && n.contains("x64"))
        } else if *id == "directx" {
            // The June 2010 runtime installs the D3DX helpers old games load.
            windir.join(r"System32\d3dx9_43.dll").exists()
        } else if *id == "webview2" {
            // Microsoft's documented check: a version under EdgeUpdate\Clients.
            const KEY: &str = r"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
            [(Hive::LocalMachine, format!(r"SOFTWARE\WOW6432Node\{KEY}")), (Hive::CurrentUser, format!(r"Software\{KEY}"))].iter().any(|(h, k)| {
                matches!(sys.get_value(*h, k, "pv"), Ok(Some(RegValue::Sz(v))) if !v.is_empty() && v != "0.0.0.0")
            })
        } else {
            false
        };
        if have {
            out.insert(id.to_string());
        }
    }
    out
}

/// What the wizard reads before showing the plan.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    pub apps: Catalogue,
    pub installed_apps: HashSet<String>,
    pub installed_runtimes: HashSet<String>,
    /// Tweaks already in place on this PC.
    pub applied_tweaks: HashSet<String>,
    /// The active power plan, DNS provider and whether services match the advice, as a profile names them.
    pub power_now: Option<String>,
    pub dns_now: Option<String>,
    pub services_match: bool,
    pub gpus: Vec<gpu::Gpu>,
    pub winget: Option<String>,
    pub clean_rules: Vec<Rule>,
    pub problems: Vec<String>,
}

/// Reads everything the plan depends on. Only reads.
pub fn prepare(progress: &mut dyn FnMut(&str)) -> Prepared {
    let mut p = Prepared::default();
    progress("Loading the app catalogue…");
    let (cat, problems) = Catalogue::load();
    p.problems = problems;
    progress("Checking what's installed…");
    p.winget = crate::apps::winget::version();
    let det = crate::apps::detect::detect(&cat);
    if let Some(w) = det.winget_problem {
        p.problems.push(format!("winget: {w}"));
    }
    p.installed_apps = det.installed.into_keys().collect();
    let windir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into());
    p.installed_runtimes = installed_runtimes(&WindowsSystem, &crate::apps::detect::arp_names(), &windir);
    p.apps = cat;
    progress("Checking tweaks…");
    let tcat = tweaks::Catalogue::builtin();
    let build = tweaks::windows_build(&WindowsSystem);
    p.applied_tweaks = tcat.tweaks.iter().filter(|t| matches!(tweaks::state(&WindowsSystem, t, build), Ok(tweaks::State::Applied))).map(|t| t.id.clone()).collect();
    let now = crate::profile::capture_settings();
    p.power_now = now.power;
    p.dns_now = now.dns;
    p.services_match = now.services == "recommended";
    progress("Looking at the graphics card…");
    p.gpus = gpu::list().unwrap_or_default();
    p.clean_rules = cleaner::rules(&cleaner::Places::system());
    p
}

/// Exactly what a run will do.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub restore_point: bool,
    /// Missing runtimes only.
    pub runtimes: Vec<AppEntry>,
    /// Apps not installed yet.
    pub apps: Vec<AppEntry>,
    /// Tweaks already in place (names), left alone.
    pub already_tweaks: Vec<String>,
    /// Already installed, so left alone (names).
    pub already: Vec<String>,
    pub tweaks: Vec<String>,
    pub power: Option<String>,
    pub dns: Option<String>,
    pub services: bool,
    /// None: no clean step.
    pub clean: Option<Vec<String>>,
    pub look: Option<Look>,
}

impl Plan {
    pub fn new(profile: &Profile, prep: &Prepared, tweak_cat: &tweaks::Catalogue) -> Plan {
        let s = &profile.steps;
        let mut plan = Plan { restore_point: s.restore_point, look: profile.look.clone(), ..Default::default() };
        if s.runtimes {
            plan.runtimes = runtime_entries().into_iter().filter(|r| !profile.runtimes.skip.contains(&r.id) && !prep.installed_runtimes.contains(&r.id)).collect();
        }
        if s.apps {
            for a in profile.app_entries(&prep.apps) {
                if prep.installed_apps.contains(&a.id) {
                    plan.already.push(a.name.clone());
                } else {
                    plan.apps.push(a);
                }
            }
        }
        if s.optimise {
            let o = &profile.optimise;
            for id in profile.tweak_ids(tweak_cat) {
                let Some(t) = tweak_cat.get(&id) else { continue };
                if prep.applied_tweaks.contains(&id) {
                    plan.already_tweaks.push(t.name.clone());
                } else {
                    plan.tweaks.push(id);
                }
            }
            plan.power = o.power.clone().filter(|p| crate::profile::POWER_PLANS.contains(&p.as_str()));
            plan.dns = o.dns.clone().filter(|d| d == "auto" || dns::provider(d).is_some());
            plan.services = o.services == "recommended";
            // Already like that: nothing to do.
            if plan.power.is_some() && plan.power == prep.power_now {
                plan.already_tweaks.push(format!("Power plan: {}", plan.power.take().unwrap_or_default()));
            }
            let dns_same = plan.dns.as_deref().is_some_and(|d| d != "auto" && Some(d) == prep.dns_now.as_deref());
            if dns_same {
                plan.already_tweaks.push(format!("DNS: {}", plan.dns.take().unwrap_or_default()));
            }
            if plan.services && prep.services_match {
                plan.services = false;
                plan.already_tweaks.push("Services: as recommended".into());
            }
        }
        if s.clean {
            let known: HashSet<&str> = prep.clean_rules.iter().map(|r| r.id.as_str()).collect();
            plan.clean = Some(match &profile.clean.items {
                Some(ids) => ids.iter().filter(|i| known.contains(i.as_str())).cloned().collect(),
                None => prep.clean_rules.iter().filter(|r| r.recommended).map(|r| r.id.clone()).collect(),
            });
        }
        plan
    }

    pub fn optimise_count(&self) -> usize {
        self.tweaks.len() + usize::from(self.power.is_some()) + usize::from(self.dns.is_some()) + usize::from(self.services)
    }

    /// Steps with something to do.
    pub fn steps(&self) -> Vec<StepKind> {
        let mut out = Vec::new();
        if self.restore_point {
            out.push(StepKind::RestorePoint);
        }
        if !self.runtimes.is_empty() {
            out.push(StepKind::Runtimes);
        }
        if !self.apps.is_empty() {
            out.push(StepKind::Apps);
        }
        if self.optimise_count() > 0 {
            out.push(StepKind::Optimise);
        }
        if self.clean.as_ref().is_some_and(|c| !c.is_empty()) {
            out.push(StepKind::Clean);
        }
        out
    }

    /// Live runs change Windows settings: they need admin (dry runs don't).
    pub fn needs_admin(&self) -> bool {
        !self.steps().is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StepKind {
    RestorePoint,
    Runtimes,
    Apps,
    Optimise,
    Clean,
}

impl StepKind {
    pub fn title(self) -> &'static str {
        match self {
            StepKind::RestorePoint => "Restore point",
            StepKind::Runtimes => "Runtimes",
            StepKind::Apps => "Apps",
            StepKind::Optimise => "Optimise",
            StepKind::Clean => "Clean",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Done,
    /// Some items failed; the rest went through.
    Partly,
    Failed(String),
    /// Not run: an earlier step stopped the run, or it was cancelled.
    NotRun(String),
}

#[derive(Clone, Debug)]
pub struct StepResult {
    pub kind: StepKind,
    pub outcome: Outcome,
    pub headline: String,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub steps: Vec<StepResult>,
    pub installed: usize,
    pub runtimes: usize,
    pub failed_apps: usize,
    pub changed_settings: usize,
    pub freed: u64,
    pub restart_suggested: bool,
    pub dry_run: bool,
}

impl Report {
    pub fn headline(&self) -> String {
        let c = crate::format::count;
        let mut installs = Vec::new();
        if self.runtimes > 0 {
            installs.push(c(self.runtimes, "runtime", "runtimes"));
        }
        if self.installed > 0 {
            installs.push(c(self.installed, "app", "apps"));
        }
        let dry = self.dry_run;
        let mut parts = Vec::new();
        if !installs.is_empty() {
            parts.push(format!("{} {}", if dry { "install" } else { "installed" }, installs.join(" and ")));
        }
        if self.changed_settings > 0 {
            parts.push(format!("{} {}", if dry { "change" } else { "changed" }, c(self.changed_settings, "setting", "settings")));
        }
        if self.freed > 0 {
            parts.push(format!("{} {}", if dry { "free" } else { "freed" }, crate::format::bytes(self.freed)));
        }
        if parts.is_empty() {
            return if dry { "Dry run: nothing would change".into() } else { "Nothing needed changing".into() };
        }
        let s = parts.join(", ");
        if dry {
            format!("Dry run: would {s}")
        } else {
            let mut ch = s.chars();
            ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
        }
    }
}

/// What a run reports as it goes.
#[derive(Clone, Debug)]
pub enum Event {
    Step(StepKind),
    Status(String),
    /// An app or runtime moved along (index into the plan's list).
    App { step: StepKind, index: usize, stage: Stage },
    Finished(StepResult),
}

type Cancel = Arc<dyn Fn() -> bool + Send + Sync>;
type On = Arc<dyn Fn(Event) + Send + Sync>;

/// Runs the plan. Stops before changing anything if the restore point fails.
pub fn run(plan: &Plan, dry_run: bool, elevated: bool, cancel: Cancel, on: On) -> Report {
    let mut report = Report { dry_run, ..Default::default() };
    let mut stopped: Option<String> = None;
    for kind in plan.steps() {
        on(Event::Step(kind));
        let result = if let Some(why) = &stopped {
            StepResult { kind, outcome: Outcome::NotRun(why.clone()), headline: "Not run".into(), lines: vec![] }
        } else if cancel() {
            stopped = Some("Cancelled".into());
            StepResult { kind, outcome: Outcome::NotRun("Cancelled".into()), headline: "Cancelled".into(), lines: vec![] }
        } else {
            match kind {
                StepKind::RestorePoint => {
                    let r = step_restore(dry_run, &on);
                    if let Outcome::Failed(e) = &r.outcome {
                        stopped = Some(format!("The restore point failed ({e}), so nothing was changed. Untick the restore point to run without one."));
                    }
                    r
                }
                StepKind::Runtimes => step_apps(kind, &plan.runtimes, dry_run, &cancel, &on, &mut report),
                StepKind::Apps => step_apps(kind, &plan.apps, dry_run, &cancel, &on, &mut report),
                StepKind::Optimise => step_optimise(plan, dry_run, &on, &mut report),
                StepKind::Clean => step_clean(plan.clean.as_deref().unwrap_or(&[]), dry_run, elevated, &cancel, &on, &mut report),
            }
        };
        on(Event::Finished(result.clone()));
        report.steps.push(result);
    }
    report
}

fn step_restore(dry_run: bool, on: &On) -> StepResult {
    on(Event::Status("Creating a restore point (this can take a minute)…".into()));
    let what = "MotionTool Fresh Install";
    let mut lines = Vec::new();
    let mut attempt = restore::create(what, dry_run);
    if let Err(Error::ProtectionOff(drive)) = &attempt {
        // Often off on a new install: turn it on for the system drive, then try again.
        on(Event::Status(format!("Turning on System Protection for {drive}…")));
        match restore::enable_protection(dry_run) {
            Ok(()) => {
                lines.push(format!("Turned on System Protection for {drive}"));
                attempt = restore::create(what, dry_run);
            }
            Err(e) => attempt = Err(e),
        }
    }
    match attempt {
        Ok(restore::Outcome::Created { description }) => StepResult { kind: StepKind::RestorePoint, outcome: Outcome::Done, headline: format!("Created \"{description}\""), lines },
        Ok(restore::Outcome::WouldCreate { description }) => StepResult { kind: StepKind::RestorePoint, outcome: Outcome::Done, headline: format!("Would create \"{description}\""), lines },
        Err(e) => StepResult { kind: StepKind::RestorePoint, outcome: Outcome::Failed(e.to_string()), headline: "No restore point".into(), lines },
    }
}

fn step_apps(kind: StepKind, list: &[AppEntry], dry_run: bool, cancel: &Cancel, on: &On, report: &mut Report) -> StepResult {
    let mut lines = Vec::new();
    if crate::apps::winget::version().is_none() {
        on(Event::Status("winget is missing: setting it up first…".into()));
        match crate::apps::winget::repair(dry_run) {
            Ok(msg) => lines.push(msg),
            Err(e) => return StepResult { kind, outcome: Outcome::Failed(format!("winget isn't available: {e}")), headline: "winget isn't available".into(), lines },
        }
    }
    on(Event::Status(format!("Installing {}…", crate::format::count(list.len(), "item", "items"))));
    let jobs: Vec<Job> = list.iter().map(|a| Job { app: a.clone(), op: Op::Install }).collect();
    let on2 = on.clone();
    let summary: Summary = engine::run(&jobs, Arc::new(engine::RealBackend), dry_run, cancel.clone(), Arc::new(move |index, stage| on2(Event::App { step: kind, index, stage })));
    for (name, stage) in &summary.lines {
        match stage {
            Stage::Failed(e) => lines.push(format!("{name}: failed ({e})")),
            Stage::Skipped(e) => lines.push(format!("{name}: skipped ({e})")),
            _ => {}
        }
    }
    if kind == StepKind::Runtimes {
        report.runtimes += summary.done;
    } else {
        report.installed += summary.done;
    }
    report.failed_apps += summary.failed;
    report.restart_suggested |= summary.reboot_needed || (kind == StepKind::Runtimes && summary.done > 0 && !dry_run);
    let outcome = match (summary.failed + summary.cancelled, summary.done + summary.skipped) {
        (0, _) => Outcome::Done,
        (_, 0) => Outcome::Failed(format!("{} failed", summary.failed)),
        _ => Outcome::Partly,
    };
    let headline = if dry_run { format!("{} would be installed", crate::format::count(summary.done, "item", "items")) } else { summary.headline(Op::Install) };
    StepResult { kind, outcome, headline, lines }
}

fn step_optimise(plan: &Plan, dry_run: bool, on: &On, report: &mut Report) -> StepResult {
    let sys = WindowsSystem;
    let eng = Engine::standard(&sys);
    let cat = tweaks::Catalogue::builtin();
    let mut lines = Vec::new();
    let mut failed = 0;
    let mut changed = 0;

    let list: Vec<&tweaks::Tweak> = plan.tweaks.iter().filter_map(|id| cat.get(id)).collect();
    let applied = tweaks::apply(&eng, &list, dry_run, |i, t| on(Event::Status(format!("Tweak {} of {}: {}", i + 1, list.len(), t.name))));
    for a in applied {
        match a.outcome {
            Ok(o) => {
                changed += o.changed;
                if o.changed > 0 && cat.get(&a.id).is_some_and(|t| matches!(t.applies, tweaks::Applies::Restart | tweaks::Applies::SignOut)) {
                    report.restart_suggested = true;
                }
            }
            Err(e) => {
                failed += 1;
                lines.push(format!("{}: {e}", a.name));
            }
        }
    }

    if let Some(p) = &plan.power {
        on(Event::Status("Setting the power plan…".into()));
        match power_plan(p, dry_run).and_then(|guid| eng.apply(&format!("Switch to {}", power::scheme_label(&guid)), "power", &[power::activate_action(&guid)], dry_run)) {
            Ok(o) => changed += o.changed,
            Err(e) => {
                failed += 1;
                lines.push(format!("Power plan: {e}"));
            }
        }
    }

    if let Some(d) = &plan.dns {
        on(Event::Status("Setting DNS…".into()));
        let servers = if d == "auto" { String::new() } else { dns::provider(d).map(|p| p.servers.join(",")).unwrap_or_default() };
        match dns::adapters() {
            Ok(list) => {
                for a in list.iter().filter(|a| a.up && a.physical) {
                    let what = if servers.is_empty() { "automatic DNS".to_string() } else { dns::describe(&servers) };
                    match eng.apply(&format!("Use {what} on {}", a.alias), "dns", &[dns::set_action(a, &servers)], dry_run) {
                        Ok(o) => changed += o.changed,
                        Err(e) => {
                            failed += 1;
                            lines.push(format!("DNS on {}: {e}", a.alias));
                        }
                    }
                }
            }
            Err(e) => {
                failed += 1;
                lines.push(format!("DNS: {e}"));
            }
        }
    }

    if plan.services {
        on(Event::Status("Setting services to the recommendations…".into()));
        match crate::startup::services(&sys) {
            Ok(svcs) => {
                let actions: Vec<_> = svcs.iter().filter_map(|(s, now)| s.wanted(*now).map(|w| s.action(w))).collect();
                if !actions.is_empty() {
                    match eng.apply("Recommended services", "services", &actions, dry_run) {
                        Ok(o) => changed += o.changed,
                        Err(e) => {
                            failed += 1;
                            lines.push(format!("Services: {e}"));
                        }
                    }
                }
            }
            Err(e) => {
                failed += 1;
                lines.push(format!("Services: {e}"));
            }
        }
    }

    report.changed_settings += changed;
    let total = plan.optimise_count();
    let outcome = match failed {
        0 => Outcome::Done,
        f if f >= total => Outcome::Failed(lines.first().cloned().unwrap_or_default()),
        _ => Outcome::Partly,
    };
    let verb = if dry_run { "would change" } else { "changed" };
    StepResult { kind: StepKind::Optimise, outcome, headline: format!("{} {verb}", crate::format::count(changed, "setting", "settings")), lines }
}

/// The GUID for a plan name, adding MotionTool's plans if they're missing.
fn power_plan(name: &str, dry_run: bool) -> Result<String> {
    let have = power::list()?;
    let has = |g: &str| have.iter().any(|s| s.guid == g);
    match name {
        "gaming" if has(power::MT_GAMING) => Ok(power::MT_GAMING.into()),
        "gaming" => power::add_gaming(dry_run),
        "ultimate" => match have.iter().find(|s| s.guid == power::MT_ULTIMATE || s.guid == power::ULTIMATE_TEMPLATE) {
            Some(s) => Ok(s.guid.clone()),
            None => power::add_ultimate(dry_run),
        },
        "high" if has(power::HIGH_PERFORMANCE) => Ok(power::HIGH_PERFORMANCE.into()),
        "high" => Err(Error::Other("High performance isn't offered on this PC (try \"gaming\")".into())),
        _ => Ok(power::BALANCED.into()),
    }
}

fn step_clean(ids: &[String], dry_run: bool, elevated: bool, cancel: &Cancel, on: &On, report: &mut Report) -> StepResult {
    let rules: Vec<Rule> = cleaner::rules(&cleaner::Places::system()).into_iter().filter(|r| ids.contains(&r.id)).collect();
    let guard = Guard::system();
    let running = crate::procs::running();
    let stop = || cancel();
    let mut lines = Vec::new();
    let mut freed = 0;
    let mut skipped = 0;
    for r in &rules {
        if stop() {
            break;
        }
        on(Event::Status(format!("Measuring {}…", r.name)));
        let found = cleaner::scan(r, &guard, &stop);
        if found.bytes == 0 && found.files == 0 && !matches!(r.how, cleaner::How::RecycleBin) {
            continue;
        }
        on(Event::Status(format!("Cleaning {}…", r.name)));
        let c = cleaner::clean(r, &found, &guard, elevated, &running, dry_run, &stop, &mut |_| {});
        freed += c.bytes;
        if let Some(why) = c.skipped {
            skipped += 1;
            lines.push(format!("{}: skipped ({why})", r.name));
        } else if c.bytes > 0 {
            lines.push(format!("{}: {}", r.name, crate::format::bytes(c.bytes)));
        }
    }
    report.freed += freed;
    let verb = if dry_run { "would be freed" } else { "freed" };
    StepResult {
        kind: StepKind::Clean,
        outcome: if skipped > 0 && freed == 0 { Outcome::Partly } else { Outcome::Done },
        headline: format!("{} {verb}", crate::format::bytes(freed)),
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Profile;
    use crate::system::MemorySystem;

    #[test]
    fn runtimes_are_all_microsoft_winget_packages() {
        let ids: HashSet<&str> = RUNTIMES.iter().map(|r| r.0).collect();
        assert_eq!(ids.len(), RUNTIMES.len(), "unique ids");
        for (_, _, w) in RUNTIMES {
            assert!(w.starts_with("Microsoft.") && crate::apps::catalogue::valid_winget_id(w), "{w}");
        }
    }

    #[test]
    fn visual_cpp_names_match_the_right_runtime() {
        let names = [
            ("Microsoft Visual C++ v14 Redistributable (x64) - 14.51.36247", "2015", true),
            ("Microsoft Visual C++ 2015-2022 Redistributable (x86) - 14.38.33135", "2015", false),
            ("Microsoft Visual C++ 2013 Redistributable (x64) - 12.0.30501", "2013", true),
            ("Microsoft Visual C++ 2012 Redistributable (x86) - 11.0.61030", "2012", false),
            ("Microsoft Visual C++ 2010  x64 Redistributable - 10.0.40219", "2010", true),
            ("Microsoft Visual C++ 2008 Redistributable - x86 9.0.30729.6161", "2008", false),
            ("Microsoft Visual C++ 2005 Redistributable", "2005", false),
            ("Microsoft Visual C++ 2005 Redistributable (x64)", "2005", true),
        ];
        for (n, year, x64) in names {
            assert!(vc_matches(n, year, x64), "{n}");
            assert!(!vc_matches(n, year, !x64), "{n} wrong arch");
        }
        assert!(!vc_matches("Microsoft Visual C++ 2013 Redistributable (x64) - 12.0.30501", "2012", true));
        assert!(!vc_matches("Microsoft Visual C++ 2022 X64 Minimum Runtime - 14.38", "2015", true), "minimum runtime isn't the redistributable");
    }

    #[test]
    fn installed_runtimes_from_names_registry_and_files() {
        let mut arp = HashMap::new();
        for n in ["microsoft visual c++ v14 redistributable (x64) - 14.51.36247", "microsoft windows desktop runtime - 8.0.13 (x64)"] {
            arp.insert(n.to_string(), String::new());
        }
        let sys = MemorySystem::new();
        sys.set_value(Hive::LocalMachine, r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}", "pv", &RegValue::Sz("158.0.4370.61".into())).unwrap();
        let win = std::env::temp_dir().join(format!("mt-win-{}", std::process::id()));
        std::fs::create_dir_all(win.join("System32")).unwrap();
        std::fs::write(win.join(r"System32\d3dx9_43.dll"), b"x").unwrap();
        let have = installed_runtimes(&sys, &arp, &win);
        let want: HashSet<String> = ["vcredist-2015-x64", "dotnet-desktop-8", "webview2", "directx"].iter().map(|s| s.to_string()).collect();
        assert_eq!(have, want);
        let _ = std::fs::remove_dir_all(&win);
    }

    fn prepared() -> Prepared {
        Prepared {
            apps: Catalogue::builtin(),
            installed_apps: ["steam".to_string()].into_iter().collect(),
            installed_runtimes: ["vcredist-2015-x64".to_string()].into_iter().collect(),
            clean_rules: cleaner::rules(&cleaner::Places::system()),
            ..Default::default()
        }
    }

    #[test]
    fn plan_skips_whats_installed_and_unknown() {
        let t = tweaks::Catalogue::builtin();
        let mut p = Profile::default();
        p.apps.install = vec!["brave".into(), "steam".into(), "made-up".into()];
        p.runtimes.skip = vec!["vcredist-2005-x86".into()];
        p.optimise.tweaks = vec!["file-extensions".into(), "nope".into()];
        p.optimise.power = Some("turbo".into());
        p.optimise.dns = Some("cloudflare".into());
        p.optimise.services = "recommended".into();
        p.clean.items = Some(vec!["user-temp".into(), "nope".into()]);
        let plan = Plan::new(&p, &prepared(), &t);
        assert_eq!(plan.apps.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["brave"]);
        assert_eq!(plan.already, vec!["Steam".to_string()]);
        assert!(!plan.runtimes.iter().any(|r| r.id == "vcredist-2015-x64" || r.id == "vcredist-2005-x86"));
        assert_eq!(plan.runtimes.len(), RUNTIMES.len() - 2);
        assert_eq!(plan.tweaks, vec!["file-extensions".to_string()]);
        assert_eq!(plan.power, None, "unknown plans are dropped");
        assert_eq!(plan.dns.as_deref(), Some("cloudflare"));
        assert_eq!(plan.clean, Some(vec!["user-temp".to_string()]));
        assert_eq!(plan.optimise_count(), 3);
        assert_eq!(plan.steps(), vec![StepKind::RestorePoint, StepKind::Runtimes, StepKind::Apps, StepKind::Optimise, StepKind::Clean]);
    }

    #[test]
    fn steps_can_be_turned_off_and_clean_defaults_to_recommended() {
        let t = tweaks::Catalogue::builtin();
        let mut p = Profile::default();
        p.steps.runtimes = false;
        p.steps.apps = false;
        p.steps.optimise = false;
        p.steps.restore_point = false;
        p.optimise.tweaks = vec!["file-extensions".into()];
        let plan = Plan::new(&p, &prepared(), &t);
        assert!(plan.runtimes.is_empty() && plan.apps.is_empty() && plan.tweaks.is_empty());
        let clean = plan.clean.clone().unwrap();
        let rec: Vec<String> = prepared().clean_rules.iter().filter(|r| r.recommended).map(|r| r.id.clone()).collect();
        assert_eq!(clean, rec);
        assert!(!clean.contains(&"recycle-bin".to_string()) && !clean.contains(&"windows-old".to_string()), "never the opt-in ones by default");
        assert_eq!(plan.steps(), vec![StepKind::Clean]);
        p.steps.clean = false;
        assert!(Plan::new(&p, &prepared(), &t).steps().is_empty());
    }

    #[test]
    fn an_empty_dry_run_reports_nothing_to_do() {
        let plan = Plan::default();
        let r = run(&plan, true, false, Arc::new(|| false), Arc::new(|_| {}));
        assert!(r.steps.is_empty());
        assert_eq!(r.headline(), "Dry run: nothing would change");
        let r2 = Report { installed: 3, freed: 2 * 1024 * 1024 * 1024, changed_settings: 1, ..Default::default() };
        assert_eq!(r2.headline(), "Installed 3 apps, changed 1 setting, freed 2.0 GB");
        let r3 = Report { installed: 2, runtimes: 10, dry_run: true, ..Default::default() };
        assert_eq!(r3.headline(), "Dry run: would install 10 runtimes and 2 apps");
    }

    #[test]
    fn a_dry_run_restore_point_and_cancel_stop_cleanly() {
        // Restore point in dry run never touches Windows; cancelling before the
        // next step marks every later step "not run".
        let plan = Plan { restore_point: true, tweaks: vec!["file-extensions".into()], ..Default::default() };
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        let cancel: Cancel = Arc::new(move || c.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1);
        let r = run(&plan, true, false, cancel, Arc::new(|_| {}));
        assert_eq!(r.steps.len(), 2);
        assert_eq!(r.steps[0].outcome, Outcome::Done);
        assert!(r.steps[0].headline.starts_with("Would create"));
        assert!(matches!(r.steps[1].outcome, Outcome::NotRun(_)));
        assert_eq!(r.changed_settings, 0);
    }
}
