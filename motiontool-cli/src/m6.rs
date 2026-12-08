//! `clean`, `uninstall`, `startup` and `services`: the Drive Cleaner, App
//! Uninstaller and Startup & Services from the command line.

use std::sync::atomic::{AtomicBool, Ordering};

use clap::Subcommand;
use motiontool_core::cleaner::{self, Places};
use motiontool_core::history::Engine;
use motiontool_core::safety::Guard;
use motiontool_core::startup;
use motiontool_core::system::WindowsSystem;
use motiontool_core::uninstall::{self, leftovers, run};
use motiontool_core::{elevation, format, procs, Error, Result};

#[derive(Subcommand)]
pub enum CleanCmd {
    /// Every cleaner item with its size now.
    Scan {
        /// Include the opt-in ones (cookies, history) and show their sizes too.
        #[arg(long)]
        all: bool,
    },
    /// Clean items by id (or --recommended).
    Run {
        ids: Vec<String>,
        #[arg(long)]
        recommended: bool,
        #[arg(long, short)]
        yes: bool,
    },
    /// What DISM could free from the component store (admin, a minute or two).
    AnalyseDism,
}

#[derive(Subcommand)]
pub enum UninstallCmd {
    /// Installed apps (desktop and Store) with size, install date and last used.
    List {
        /// largest | used | name | date
        #[arg(long, default_value = "largest")]
        sort: String,
        #[arg(long, default_value_t = 40)]
        top: usize,
        /// Skip Store apps (faster).
        #[arg(long)]
        no_store: bool,
    },
    /// What uninstalling would run for apps matching a name.
    Plan {
        name: String,
        #[arg(long)]
        interactive: bool,
    },
    /// Uninstall apps matching names (exact names, or a unique part).
    Run {
        names: Vec<String>,
        #[arg(long)]
        interactive: bool,
        #[arg(long, short)]
        yes: bool,
    },
    /// What an app left behind (run after uninstalling; works for installed apps too, as a preview).
    Leftovers { name: String },
}

#[derive(Subcommand)]
pub enum StartupCmd {
    /// Everything that starts with Windows.
    List,
    /// Turn entries off by name (Task Manager-style; undo from History).
    Disable {
        names: Vec<String>,
        #[arg(long, short)]
        yes: bool,
    },
    Enable {
        names: Vec<String>,
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub enum ServicesCmd {
    /// The curated services with their start type and recommendation.
    List,
    /// Apply the recommendations (all, or the names given).
    Apply {
        names: Vec<String>,
        #[arg(long, short)]
        yes: bool,
    },
}

fn stop_flag() -> &'static AtomicBool {
    static STOP: AtomicBool = AtomicBool::new(false);
    &STOP
}

pub fn clean(cmd: CleanCmd, dry: bool) -> Result<()> {
    let places = Places::system();
    let rules = cleaner::rules(&places);
    let guard = Guard::system();
    let stop = || stop_flag().load(Ordering::Relaxed);
    match cmd {
        CleanCmd::Scan { all } => {
            let mut group = None;
            let mut total = 0;
            for r in &rules {
                if r.private_data && !all {
                    continue;
                }
                if group != Some(r.group) {
                    group = Some(r.group);
                    println!("\n{}", r.group.label());
                }
                let f = cleaner::scan(r, &guard, &stop);
                let size = if f.unknown { "?".to_string() } else { format::bytes(f.bytes) };
                let flags = [r.recommended.then_some("recommended"), r.needs_admin.then_some("admin"), r.private_data.then_some("opt-in")].into_iter().flatten().collect::<Vec<_>>().join(", ");
                println!("  {:>9}  {:<20} {}{}", size, r.id, r.name, if flags.is_empty() { String::new() } else { format!("  [{flags}]") });
                if r.recommended {
                    total += f.bytes;
                }
            }
            println!("\nRecommended items free about {}. Clean with: motiontool-cli clean run --recommended --yes", format::bytes(total));
        }
        CleanCmd::Run { ids, recommended, yes } => {
            let picked: Vec<&cleaner::Rule> = rules.iter().filter(|r| ids.iter().any(|i| i.eq_ignore_ascii_case(&r.id)) || (recommended && r.recommended)).collect();
            if picked.is_empty() {
                return Err(Error::Other("nothing picked: give ids from `clean scan`, or --recommended".into()));
            }
            for id in &ids {
                if !rules.iter().any(|r| r.id.eq_ignore_ascii_case(id)) {
                    return Err(Error::Other(format!("no cleaner item \"{id}\" on this PC")));
                }
            }
            let found: Vec<cleaner::Found> = picked.iter().map(|r| cleaner::scan(r, &guard, &stop)).collect();
            for (r, f) in picked.iter().zip(&found) {
                println!("  {:>9}  {}", if f.unknown { "?".into() } else { format::bytes(f.bytes) }, r.name);
            }
            if !yes && !dry {
                println!("\nNothing done yet. Run again with --yes to clean, or --dry-run to rehearse.");
                return Ok(());
            }
            let running = procs::running();
            let elevated = elevation::is_elevated();
            let (mut bytes, mut skipped_files) = (0, 0);
            for (r, f) in picked.iter().zip(&found) {
                let c = cleaner::clean(r, f, &guard, elevated, &running, dry, &stop, &mut |_| {});
                bytes += c.bytes;
                skipped_files += c.failed.len();
                match c.skipped {
                    Some(why) => println!("  skipped {}: {why}", r.name),
                    None => println!("  {} {}: {}", if dry { "would free" } else { "freed" }, r.name, format::bytes(c.bytes)),
                }
            }
            println!("\n{} {}{}", if dry { "Dry run: would free" } else { "Freed" }, format::bytes(bytes), if skipped_files > 0 { format!(" ({skipped_files} files in use were skipped)") } else { String::new() });
        }
        CleanCmd::AnalyseDism => {
            if !elevation::is_elevated() {
                return Err(Error::NeedsAdmin);
            }
            println!("Asking DISM (this takes a minute or two)…");
            let a = cleaner::analyse_component_store()?;
            println!("Backups and disabled features: {}. Cleanup recommended: {}", format::bytes(a.reclaimable), if a.recommended { "yes" } else { "no" });
        }
    }
    Ok(())
}

fn date(t: Option<std::time::SystemTime>) -> String {
    t.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d").to_string()).unwrap_or_else(|| "-".into())
}

fn pick<'a>(apps: &'a [uninstall::App], name: &str) -> Result<&'a uninstall::App> {
    let n = name.to_lowercase();
    if let Some(a) = apps.iter().find(|a| a.name.to_lowercase() == n) {
        return Ok(a);
    }
    let hits: Vec<&uninstall::App> = apps.iter().filter(|a| a.name.to_lowercase().contains(&n)).collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(Error::Other(format!("no installed app matches \"{name}\""))),
        many => Err(Error::Other(format!("\"{name}\" matches {}: {}", many.len(), many.iter().take(6).map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")))),
    }
}

pub fn uninstall(cmd: UninstallCmd, dry: bool) -> Result<()> {
    let stop = || stop_flag().load(Ordering::Relaxed);
    let load = |store: bool, sizes: bool| uninstall::list(store, sizes, &|s| eprintln!("{s}"), &stop);
    match cmd {
        UninstallCmd::List { sort, top, no_store } => {
            let mut apps = load(!no_store, true);
            match sort.as_str() {
                "used" => apps.sort_by_key(|a| a.last_used.map(std::cmp::Reverse)),
                "date" => apps.sort_by_key(|a| std::cmp::Reverse(a.installed)),
                "name" => {}
                _ => apps.sort_by_key(|a| std::cmp::Reverse(a.best_size())),
            }
            println!("{:>9}  {:<10} {:<10} {:<18} name", "size", "installed", "last used", "kind");
            for a in apps.iter().take(top) {
                let size = match (a.size, a.reported_size) {
                    (Some(s), _) => format::bytes(s),
                    (None, Some(r)) => format!("~{}", format::bytes(r)),
                    _ => "-".into(),
                };
                println!("{:>9}  {:<10} {:<10} {:<18} {}{}", size, date(a.installed), date(a.last_used), a.installer.label(), a.name, a.winget_id.as_deref().map(|w| format!("  (winget: {w})")).unwrap_or_default());
            }
            println!("\n{} apps.{}", apps.len(), if elevation::is_elevated() { "" } else { " Last used needs admin (it reads Prefetch)." });
        }
        UninstallCmd::Plan { name, interactive } => {
            let apps = load(true, false);
            let a = pick(&apps, &name)?;
            println!("{} {} ({})", a.name, a.version, a.installer.label());
            println!("  {}", run::plan(a, !interactive)?.describe());
        }
        UninstallCmd::Run { names, interactive, yes } => {
            let apps = load(true, false);
            let picked: Vec<&uninstall::App> = names.iter().map(|n| pick(&apps, n)).collect::<Result<_>>()?;
            let plans: Vec<run::Plan> = picked.iter().map(|a| run::plan(a, !interactive)).collect::<Result<_>>()?;
            for (a, p) in picked.iter().zip(&plans) {
                println!("  {}: {}", a.name, p.describe());
            }
            if !yes && !dry {
                println!("\nNothing done yet. Run again with --yes to uninstall.");
                return Ok(());
            }
            for (a, p) in picked.iter().zip(&plans) {
                let out = run::uninstall(a, p, dry, &stop);
                println!("  {}: {out:?}", a.name);
            }
        }
        UninstallCmd::Leftovers { name } => {
            let apps = load(false, false);
            let a = pick(&apps, &name)?;
            let others: Vec<_> = apps.iter().filter(|o| o.id != a.id).filter_map(|o| o.install_location.clone()).collect();
            let found = leftovers::find(a, &others, &leftovers::Places::system(), &Guard::system(), false);
            if found.is_empty() {
                println!("Nothing found for {}.", a.name);
            }
            for l in found {
                println!("  [{}] {:>9}  {}  ({})", if l.suggested { "x" } else { " " }, if l.bytes > 0 { format::bytes(l.bytes) } else { String::new() }, l.label(), l.reason);
            }
        }
    }
    Ok(())
}

fn find_entries<'a>(all: &'a [startup::Entry], names: &[String]) -> Result<Vec<&'a startup::Entry>> {
    names
        .iter()
        .map(|n| {
            let hits: Vec<&startup::Entry> = all.iter().filter(|e| e.name.eq_ignore_ascii_case(n)).collect();
            match hits.as_slice() {
                [] => Err(Error::Other(format!("nothing called \"{n}\" starts with Windows (see `startup list`)"))),
                [one] => Ok(*one),
                _ => Err(Error::Other(format!("\"{n}\" is in more than one place"))),
            }
        })
        .collect()
}

pub fn startup(cmd: StartupCmd, dry: bool) -> Result<()> {
    let sys = WindowsSystem;
    let all = startup::list(&sys);
    match cmd {
        StartupCmd::List => {
            for e in &all {
                let state = if e.missing { "missing" } else if e.enabled { "on" } else { "off" };
                println!("  {:<8} {:<8} {:<28} {:<30} {}", state, e.impact.label(), e.place.label(), e.name, e.publisher);
            }
            println!("\nImpact is estimated from how much each program loads.");
        }
        StartupCmd::Disable { names, yes } | StartupCmd::Enable { names, yes } if names.is_empty() => {
            let _ = yes;
            return Err(Error::Other("give the names from `startup list`".into()));
        }
        StartupCmd::Disable { names, yes } => toggle(&all, &names, false, dry, yes)?,
        StartupCmd::Enable { names, yes } => toggle(&all, &names, true, dry, yes)?,
    }
    Ok(())
}

fn toggle(all: &[startup::Entry], names: &[String], enable: bool, dry: bool, yes: bool) -> Result<()> {
    let sys = WindowsSystem;
    let picked = find_entries(all, names)?;
    let actions: Vec<_> = picked.iter().flat_map(|e| startup::toggle_actions(e, enable)).collect();
    let title = format!("{} at startup: {}", if enable { "Turn on" } else { "Turn off" }, picked.iter().map(|e| e.name.as_str()).collect::<Vec<_>>().join(", "));
    crate::extras::apply_settings(&Engine::standard(&sys), &title, "startup", &actions, dry, yes)
}

pub fn services(cmd: ServicesCmd, dry: bool) -> Result<()> {
    let sys = WindowsSystem;
    let list = startup::services(&sys)?;
    match cmd {
        ServicesCmd::List => {
            let mut cat = String::new();
            for (s, now) in &list {
                if s.category != cat {
                    cat = s.category.clone();
                    println!("\n{cat}");
                }
                let advice = match s.wanted(*now) {
                    Some(w) => format!("-> {}", w.label()),
                    None => "ok".into(),
                };
                println!("  {:<20} {:<20} {:<12} {}", s.name, now.label(), advice, s.title);
            }
        }
        ServicesCmd::Apply { names, yes } => {
            let actions: Vec<_> = list
                .iter()
                .filter(|(s, _)| names.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(&s.name)))
                .filter_map(|(s, now)| s.wanted(*now).map(|w| s.action(w)))
                .collect();
            if actions.is_empty() {
                println!("Every service already matches the recommendation.");
                return Ok(());
            }
            crate::extras::apply_settings(&Engine::standard(&sys), "Recommended service start types", "services", &actions, dry, yes)?;
        }
    }
    Ok(())
}
