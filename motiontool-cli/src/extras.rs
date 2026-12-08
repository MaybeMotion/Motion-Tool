//! `motiontool power|dns|updates|fix|bench …`: the rest of the Optimise page.

use clap::Subcommand;
use motiontool_core::history::{Action, Engine};
use motiontool_core::settings::Settings;
use motiontool_core::system::WindowsSystem;
use motiontool_core::tweaks::{self, Catalogue};
use motiontool_core::{bench, dns, elevation, fixes, power, restore, Error, Result};

#[derive(Subcommand)]
pub enum PowerCmd {
    /// The power plans on this PC.
    List,
    /// Add Windows' hidden Ultimate Performance plan.
    AddUltimate,
    /// Add (or refresh) the MotionTool Gaming plan.
    AddGaming,
    /// Switch plan: balanced, high, ultimate, gaming or a GUID. Recorded in History.
    Use {
        plan: String,
        #[arg(long, short)]
        yes: bool,
    },
    /// Remove a plan MotionTool added (ultimate or gaming).
    Remove { plan: String },
}

#[derive(Subcommand)]
pub enum DnsCmd {
    /// Network adapters and the DNS servers each uses.
    Adapters,
    /// Measure each provider's latency from here (sends a few DNS queries to each).
    Test,
    /// Use a provider (cloudflare, cloudflare-malware, google, quad9, adguard, opendns) or auto.
    Set {
        provider: String,
        /// Adapter name, e.g. Ethernet (default: the first connected one).
        #[arg(long)]
        adapter: Option<String>,
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub enum BenchCmd {
    /// Run a check (about 10 seconds) and save it.
    Run {
        #[arg(long, default_value = "Check")]
        label: String,
    },
    /// Saved checks.
    List,
    /// Compare two saved checks by id.
    Compare { before: u64, after: u64 },
    /// Delete a saved check.
    Remove { id: u64 },
}

/// Preview, then (with --yes) apply Setting steps through History.
pub(crate) fn apply_settings(eng: &Engine, title: &str, source: &str, actions: &[Action], dry: bool, yes: bool) -> Result<()> {
    let diff = eng.preview(actions)?;
    for l in &diff {
        println!("  {}: {} -> {}{}", l.target, l.before, l.after, if l.unchanged { " (already set)" } else { "" });
    }
    if diff.iter().all(|l| l.unchanged) {
        println!("Nothing to change.");
        return Ok(());
    }
    if !yes && !dry {
        println!("\nNothing done yet. Run again with --yes to apply, or --dry-run to rehearse.");
        return Ok(());
    }
    if !dry && diff.iter().any(|l| l.needs_admin) && !elevation::is_elevated() {
        return Err(Error::NeedsAdmin);
    }
    let out = eng.apply(title, source, actions, dry)?;
    match out.entry_id {
        Some(id) => println!("Done. Recorded as History #{id}; undo with: motiontool undo {id}"),
        None if dry => println!("Dry run: would change {}.", out.changed),
        None => println!("Nothing changed."),
    }
    Ok(())
}

fn plan_guid(name: &str) -> Result<String> {
    let guid = match name.to_ascii_lowercase().as_str() {
        "balanced" => power::BALANCED.to_string(),
        "high" | "high-performance" => power::HIGH_PERFORMANCE.to_string(),
        "saver" | "power-saver" => power::POWER_SAVER.to_string(),
        "gaming" => power::MT_GAMING.to_string(),
        "ultimate" => {
            let have = power::list()?;
            have.iter().find(|s| s.guid == power::MT_ULTIMATE || s.guid == power::ULTIMATE_TEMPLATE).map(|s| s.guid.clone()).unwrap_or_else(|| power::MT_ULTIMATE.to_string())
        }
        g => g.trim_matches(['{', '}']).to_string(),
    };
    if !power::list()?.iter().any(|s| s.guid == guid) {
        return Err(Error::Other(format!("\"{name}\" isn't on this PC (see `motiontool power list`; add-ultimate / add-gaming add them)")));
    }
    Ok(guid)
}

pub fn power(cmd: PowerCmd, dry: bool) -> Result<()> {
    let sys = WindowsSystem;
    let eng = Engine::standard(&sys);
    let admin = |dry: bool| if !dry && !elevation::is_elevated() { Err(Error::NeedsAdmin) } else { Ok(()) };
    match cmd {
        PowerCmd::List => {
            for s in power::list()? {
                println!("{} {:<36} {}{}", if s.active { "*" } else { " " }, s.guid, s.name, if s.added_by_motiontool() { "  (added by MotionTool)" } else { "" });
                if !s.blurb().is_empty() {
                    println!("  {}", s.blurb());
                }
            }
        }
        PowerCmd::AddUltimate => {
            admin(dry)?;
            let g = power::add_ultimate(dry)?;
            println!("{} Ultimate Performance ({g}). Switch to it with: motiontool power use ultimate", if dry { "Would add" } else { "Added" });
        }
        PowerCmd::AddGaming => {
            admin(dry)?;
            let g = power::add_gaming(dry)?;
            println!("{} MotionTool Gaming ({g}):", if dry { "Would add" } else { "Added" });
            for (_, _, _, what) in power::GAMING_SETTINGS {
                println!("  {what}");
            }
        }
        PowerCmd::Use { plan, yes } => {
            let guid = plan_guid(&plan)?;
            apply_settings(&eng, &format!("Switch to {}", power::scheme_label(&guid)), "power", &[power::activate_action(&guid)], dry, yes)?;
        }
        PowerCmd::Remove { plan } => {
            admin(dry)?;
            let guid = plan_guid(&plan)?;
            power::remove(&guid, dry)?;
            println!("{} {}", if dry { "Would remove" } else { "Removed" }, power::scheme_label(&guid));
        }
    }
    Ok(())
}

pub fn dns(cmd: DnsCmd, dry: bool) -> Result<()> {
    let sys = WindowsSystem;
    let eng = Engine::standard(&sys);
    match cmd {
        DnsCmd::Adapters => {
            for a in dns::adapters()? {
                let how = if a.static_dns.is_empty() { "automatic" } else { "set by hand" };
                println!("{:<24} {:<5} {}\n  {} ({how})", a.alias, if a.up { "up" } else { "down" }, a.description, dns::describe(&a.in_use()));
            }
        }
        DnsCmd::Test => {
            let current = dns::adapters()?.into_iter().find(|a| a.up).map(|a| a.in_use()).unwrap_or_default();
            println!("Testing (two rounds of {} queries per server)…", 6);
            let res = dns::test_all(&current);
            for l in &res {
                let ms = l.median_ms.map(|m| format!("{m:>6.1} ms")).unwrap_or_else(|| "    no answer".into());
                println!("  {ms}  {:<32} {}/{} answered", l.label, l.answered, l.sent);
            }
            match dns::recommend(&res) {
                Some(p) => println!("\nFastest reliable provider: {} (motiontool dns set {})", p.name, p.id),
                None => println!("\nNo provider answered reliably."),
            }
        }
        DnsCmd::Set { provider, adapter, yes } => {
            let servers = if provider.eq_ignore_ascii_case("auto") {
                String::new()
            } else {
                let p = dns::provider(&provider.to_ascii_lowercase()).ok_or_else(|| Error::Other(format!("no provider \"{provider}\" (cloudflare, cloudflare-malware, google, quad9, adguard, opendns, auto)")))?;
                p.servers.join(",")
            };
            let list = dns::adapters()?;
            let a = match &adapter {
                Some(n) => list.iter().find(|a| a.alias.eq_ignore_ascii_case(n)),
                None => list.iter().find(|a| a.up),
            }
            .ok_or_else(|| Error::Other("no such adapter (see `motiontool dns adapters`)".into()))?;
            let what = if servers.is_empty() { "automatic DNS".to_string() } else { dns::describe(&servers) };
            apply_settings(&eng, &format!("Use {what} on {}", a.alias), "dns", &[dns::set_action(a, &servers)], dry, yes)?;
        }
    }
    Ok(())
}

/// `updates default|security|off`: the three Windows Update modes.
pub fn updates(mode: &str, dry: bool, yes: bool, settings: &Settings) -> Result<()> {
    let id = match mode {
        "default" => "updates-default",
        "security" => "updates-security",
        "off" => "updates-off",
        m => return Err(Error::Other(format!("no mode \"{m}\" (default, security, off)"))),
    };
    let cat = Catalogue::builtin();
    let sys = WindowsSystem;
    let eng = Engine::standard(&sys);
    let hist = eng.load()?;
    // Back to Default after MotionTool set a mode: undo it, which restores exactly what was there.
    let mine: Vec<&str> = cat.alternatives(id).iter().filter(|t| tweaks::entry_for(&hist, &t.id).is_some()).map(|t| t.id.as_str()).collect();
    if id == "updates-default" && !mine.is_empty() {
        let preview = tweaks::revert(&eng, &mine, true)?;
        for l in &preview.diff {
            println!("  {}: {} -> {}", l.target, l.before, l.after);
        }
        if dry || !yes {
            println!("\n{}", if dry { "Dry run: nothing changed." } else { "Nothing done yet. Run again with --yes." });
            return Ok(());
        }
        let out = tweaks::revert(&eng, &mine, false)?;
        if !out.failures.is_empty() {
            return Err(Error::Other(out.failures.join("; ")));
        }
        println!("Windows Update is back to how it was.");
        return Ok(());
    }
    let t = cat.get(id).ok_or_else(|| Error::Other(format!("missing tweak {id}")))?;
    if t.reduces_security {
        println!("WARNING: this stops security updates. Use it only for a short time, then run `motiontool updates default`.\n");
    }
    let actions = t.actions_on(&sys);
    let diff = eng.preview(&actions)?;
    for l in diff.iter().filter(|l| !l.unchanged) {
        println!("  {}: {} -> {}", l.target, l.before, l.after);
    }
    if !yes && !dry {
        println!("\nNothing done yet. Run again with --yes to apply, or --dry-run to rehearse.");
        return Ok(());
    }
    if !dry && !elevation::is_elevated() {
        return Err(Error::NeedsAdmin);
    }
    if settings.auto_restore_point {
        restore::create(&format!("Before {}", t.name), dry)?;
    }
    for d in tweaks::apply(&eng, &[t], dry, |_, _| {}) {
        let o = d.outcome?;
        println!("{}: {} {}", d.name, if dry { "would change" } else { "changed" }, o.changed);
    }
    Ok(())
}

pub fn fix(id: Option<String>, dry: bool, yes: bool) -> Result<()> {
    let Some(id) = id else {
        for f in fixes::FIXES {
            println!("{:<16} {} ({}{})\n  {}", f.id, f.name, f.duration, if f.restart && !f.duration.contains("restart") { ", restart after" } else { "" }, f.description);
        }
        println!("\nControl panels: {}", fixes::PANELS.iter().map(|p| p.0).collect::<Vec<_>>().join(", "));
        return Ok(());
    };
    let f = fixes::get(&id).ok_or_else(|| Error::Other(format!("no fix \"{id}\" (run `motiontool fix` to list them)")))?;
    println!("{}: {}\n", f.name, f.description);
    for c in f.commands {
        println!("  {c}");
    }
    if !yes && !dry {
        println!("\nNothing done yet. Run again with --yes (as admin) to run these.");
        return Ok(());
    }
    for line in fixes::run(&id, dry, |p| println!("{p}"))? {
        println!("{line}");
    }
    Ok(())
}

pub fn bench(cmd: BenchCmd) -> Result<()> {
    let show = |r: &bench::Run| {
        let ms = |v: Option<u64>| v.map(|v| format!("{:.1} s", v as f64 / 1000.0)).unwrap_or_else(|| "–".into());
        let pct = |v: Option<f64>| v.map(|v| format!("{v:.2}%")).unwrap_or_else(|| "–".into());
        println!("#{:<3} {:<16} {}", r.id, r.label, r.time.get(..16).unwrap_or(&r.time).replace('T', " "));
        println!("     boot {} · DPC {} · ISR {} · {} startup apps · {} / {} MB RAM · {} processes · DNS {}", ms(r.boot_ms), pct(r.dpc_pct), pct(r.isr_pct), r.startup_apps, r.ram_used_mb, r.ram_total_mb, r.processes, r.dns_ms.map(|v| format!("{v:.0} ms")).unwrap_or_else(|| "–".into()));
        for n in &r.notes {
            println!("     note: {n}");
        }
    };
    match cmd {
        BenchCmd::Run { label } => {
            let r = bench::run(&label, |p| println!("{p}"))?;
            show(&r);
        }
        BenchCmd::List => {
            let s = bench::load()?;
            if s.runs.is_empty() {
                println!("No checks saved. Run one with: motiontool bench run --label Before");
            }
            s.runs.iter().for_each(show);
        }
        BenchCmd::Compare { before, after } => {
            let s = bench::load()?;
            let get = |id: u64| s.runs.iter().find(|r| r.id == id).ok_or_else(|| Error::Other(format!("no check #{id}")));
            let (a, b) = (get(before)?, get(after)?);
            println!("{:<22} {:>14} {:>14}", "", a.label, b.label);
            for (name, x, y, better) in bench::compare(a, b) {
                let mark = match better {
                    Some(true) => "  better",
                    Some(false) => "  worse",
                    None => "",
                };
                println!("{name:<22} {x:>14} {y:>14}{mark}");
            }
        }
        BenchCmd::Remove { id } => {
            bench::delete(id)?;
            println!("Removed check #{id}.");
        }
    }
    Ok(())
}
