//! `motiontool tweaks …`: the tweak catalogue from the command line.

use clap::Subcommand;
use motiontool_core::history::Engine;
use motiontool_core::settings::Settings;
use motiontool_core::system::WindowsSystem;
use motiontool_core::tweaks::{self, Catalogue, Group, State, Tweak};
use motiontool_core::{elevation, restore, Error, Result};

#[derive(Subcommand)]
pub enum TweaksCmd {
    /// Every tweak and whether it's in effect on this PC.
    List {
        /// essential, advanced, gaming, preferences, updates or features
        #[arg(long)]
        group: Option<String>,
    },
    /// The recommended selections (standard, minimal, advanced, max-fps) and what each ticks.
    Presets,
    /// What a tweak does and exactly which settings it changes.
    Show { id: String },
    /// Apply tweaks by id (or --group essential for every Essential one not yet applied).
    Apply {
        ids: Vec<String>,
        #[arg(long)]
        group: Option<String>,
        /// Every tweak in a recommended selection that isn't applied yet (see `tweaks presets`).
        #[arg(long)]
        preset: Option<String>,
        /// Go ahead (otherwise only the plan is shown).
        #[arg(long, short)]
        yes: bool,
        #[arg(long)]
        no_restore_point: bool,
    },
    /// Undo tweaks MotionTool applied.
    Undo {
        ids: Vec<String>,
        #[arg(long, short)]
        yes: bool,
    },
    /// Restart Explorer so taskbar and File Explorer tweaks show.
    RestartExplorer,
}

fn group(s: &str) -> Result<Group> {
    Group::ALL.into_iter().find(|g| g.label().eq_ignore_ascii_case(s)).ok_or_else(|| Error::Other(format!("no group \"{s}\" (essential, advanced, gaming, preferences, updates, features)")))
}

pub fn run(cmd: TweaksCmd, dry: bool, settings: &Settings) -> Result<()> {
    let cat = Catalogue::builtin();
    let sys = WindowsSystem;
    let eng = Engine::standard(&sys);
    let build = tweaks::windows_build(&sys);
    let find = |id: &str| -> Result<&Tweak> { cat.get(id).ok_or_else(|| Error::Other(format!("no tweak \"{id}\" (see `motiontool tweaks list`)"))) };
    match cmd {
        TweaksCmd::List { group: g } => {
            let only = g.as_deref().map(group).transpose()?;
            let hist = eng.load()?;
            for g in Group::ALL.into_iter().filter(|g| only.is_none_or(|o| o == *g)) {
                println!("{}", g.label());
                for t in cat.in_group(g) {
                    let st = tweaks::state(&sys, t, build)?;
                    let mine = if tweaks::entry_for(&hist, &t.id).is_some() { " (by MotionTool)" } else { "" };
                    let warn = if t.reduces_security { "  LOWERS SECURITY" } else { "" };
                    println!("  {:<22} {:<18} {:<9} {}{mine}{warn}", t.id, st.label(), t.risk.label(), t.name);
                }
            }
        }
        TweaksCmd::Show { id } => {
            let t = find(&id)?;
            println!("{} [{}, {}]", t.name, t.group.label(), t.risk.label());
            println!("{}", t.description);
            if let Some(n) = &t.note {
                println!("Note: {n}");
            }
            println!("State: {}\n", tweaks::state(&sys, t, build)?.label());
            for l in eng.preview(&t.actions_on(&sys))? {
                let what = l.note.clone().unwrap_or_else(|| if l.unchanged { format!("{} (already set)", l.after) } else { format!("{} -> {}", l.before, l.after) });
                println!("  {}\n      {what}", l.target);
            }
        }
        TweaksCmd::Presets => {
            for p in &cat.presets {
                println!("{:<10} {} ({} tweaks)
           {}", p.id, p.name, p.tweaks.len(), p.description);
                for id in &p.tweaks {
                    if let Some(t) = cat.get(id) {
                        println!("             {:<24} {}", t.id, tweaks::state(&sys, t, build)?.label());
                    }
                }
                println!();
            }
        }
        TweaksCmd::Apply { mut ids, group: g, preset, yes, no_restore_point } => {
            if let Some(p) = preset {
                let p = cat.preset(&p).ok_or_else(|| Error::Other(format!("no preset \"{p}\" (see `motiontool tweaks presets`)")))?;
                for id in &p.tweaks {
                    if let Some(t) = cat.get(id) {
                        if matches!(tweaks::state(&sys, t, build)?, State::NotApplied | State::Partly(..) | State::Unknown) {
                            ids.push(t.id.clone());
                        }
                    }
                }
            }
            if let Some(g) = g {
                let g = group(&g)?;
                for t in cat.in_group(g) {
                    if matches!(tweaks::state(&sys, t, build)?, State::NotApplied | State::Partly(..)) {
                        ids.push(t.id.clone());
                    }
                }
            }
            let chosen = ids.iter().map(|id| find(id)).collect::<Result<Vec<_>>>()?;
            if chosen.is_empty() {
                println!("Nothing to apply.");
                return Ok(());
            }
            let mut admin = false;
            for t in &chosen {
                let diff = eng.preview(&t.actions_on(&sys))?;
                let n = diff.iter().filter(|l| !l.unchanged).count();
                admin |= diff.iter().any(|l| !l.unchanged && l.needs_admin);
                println!("{:<40} {} to change{}", t.name, n, if t.reduces_security { "  (LOWERS SECURITY)" } else { "" });
                for l in diff.iter().filter(|l| !l.unchanged) {
                    println!("    {}: {} -> {}", l.target, l.before, l.after);
                }
            }
            if !yes && !dry {
                println!("\nNothing done yet. Run again with --yes to apply, or --dry-run to rehearse.");
                return Ok(());
            }
            if admin && !elevation::is_elevated() && !dry {
                return Err(Error::NeedsAdmin);
            }
            if admin && settings.auto_restore_point && !no_restore_point {
                println!("{}", if dry { "Would create a restore point first." } else { "Creating a restore point first…" });
                restore::create(&format!("Before {} tweaks", chosen.len()), dry)?;
            }
            let done = tweaks::apply(&eng, &chosen, dry, |_, t| println!("Applying {}…", t.name));
            let mut failed = 0;
            for d in done {
                match d.outcome {
                    Ok(o) if dry => println!("  {}: would change {}", d.name, o.changed),
                    Ok(o) => println!("  {}: {} changed{}", d.name, o.changed, o.entry_id.map(|id| format!(" (History #{id})")).unwrap_or_default()),
                    Err(e) => {
                        failed += 1;
                        println!("  {}: FAILED, nothing changed: {e}", d.name)
                    }
                }
            }
            if chosen.iter().any(|t| t.applies == tweaks::Applies::Explorer) && !dry {
                println!("\nSome changes show after Explorer restarts: motiontool-cli tweaks restart-explorer");
            }
            if failed > 0 {
                return Err(Error::Other(format!("{failed} tweak(s) failed")));
            }
        }
        TweaksCmd::Undo { ids, yes } => {
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            for id in &refs {
                find(id)?;
            }
            let preview = tweaks::revert(&eng, &refs, true)?;
            for l in &preview.diff {
                println!("  {}: {} -> {}", l.target, l.before, l.after);
            }
            if !yes && !dry {
                println!("\nNothing done yet. Run again with --yes to undo.");
                return Ok(());
            }
            if dry {
                return Ok(());
            }
            let out = tweaks::revert(&eng, &refs, false)?;
            for w in &out.warnings {
                println!("warning: {w}");
            }
            if !out.failures.is_empty() {
                return Err(Error::Other(out.failures.join("; ")));
            }
            println!("Undid {} history entr{}.", out.reverted.len(), if out.reverted.len() == 1 { "y" } else { "ies" });
        }
        TweaksCmd::RestartExplorer => {
            if dry {
                println!("Would restart Explorer.");
            } else {
                tweaks::restart_explorer()?;
                println!("Explorer restarted.");
            }
        }
    }
    Ok(())
}
