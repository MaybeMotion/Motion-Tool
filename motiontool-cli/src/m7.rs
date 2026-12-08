//! `motiontool profile …` / `motiontool apply --profile …` / `motiontool gpu`:
//! the Fresh Install wizard from the command line.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clap::Subcommand;
use motiontool_core::apps::Stage;
use motiontool_core::fresh::{self, Event, Outcome, Plan};
use motiontool_core::profile::{self, Profile, Severity, Source};
use motiontool_core::settings::Settings;
use motiontool_core::{cleaner, elevation, format, gpu, tweaks, Error, Result};

#[derive(Subcommand)]
pub enum ProfileCmd {
    /// Profiles next to MotionTool, on USB sticks, and saved ones.
    List,
    /// What a profile would do on this PC (checks what's installed; changes nothing).
    Show { source: String },
    /// Save this PC's setup as a profile: installed apps, applied tweaks, power plan, DNS.
    Capture {
        #[arg(long, default_value = "My PC")]
        name: String,
        /// Where to save it (default: MotionTool's profiles folder).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Run the Fresh Install wizard with a profile (a path, gist:<id>, a gist link or an https link).
    Run {
        source: String,
        #[arg(long, short)]
        yes: bool,
    },
    /// Write a starting profile from a recommended selection (standard, max-fps, minimal).
    New {
        #[arg(default_value = "standard")]
        preset: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

static STOP: AtomicBool = AtomicBool::new(false);

pub fn profile(cmd: ProfileCmd, dry: bool, settings: &Settings) -> Result<()> {
    match cmd {
        ProfileCmd::List => {
            let near = profile::nearby();
            let saved = profile::in_dir(&profile::saved_dir());
            if near.is_empty() && saved.is_empty() {
                println!("No profiles found. Make one with `motiontool profile capture` or `profile new max-fps`.");
            }
            for (title, list) in [("Next to MotionTool and on USB sticks", near), ("Saved", saved)] {
                if list.is_empty() {
                    continue;
                }
                println!("{title}:");
                for p in list {
                    match Profile::load(&p) {
                        Ok(pr) => println!("  {:<28} {}", pr.name, p.display()),
                        Err(e) => println!("  (unreadable)                 {}: {e}", p.display()),
                    }
                }
            }
            Ok(())
        }
        ProfileCmd::Show { source } => {
            let p = load(&source)?;
            let (_, plan) = review(&p)?;
            print_plan(&plan);
            Ok(())
        }
        ProfileCmd::Capture { name, out } => {
            let look = Some(profile::Look { theme: settings.theme.clone(), accent: settings.accent.clone() });
            let p = profile::capture(&name, look, &mut |s| println!("{s}"));
            let path = out.unwrap_or_else(|| profile::saved_dir().join(profile::file_name(&name)));
            p.save(&path)?;
            println!(
                "\nSaved {}: {}, {}{}{}.\nCopy it to a USB stick (next to MotionTool.exe) or paste it into a GitHub gist.",
                path.display(),
                format::count(p.apps.install.len() + p.apps.custom.len(), "app", "apps"),
                format::count(p.optimise.tweaks.len(), "tweak", "tweaks"),
                p.optimise.power.as_ref().map(|x| format!(", power plan {x}")).unwrap_or_default(),
                p.optimise.dns.as_ref().map(|x| format!(", DNS {x}")).unwrap_or_default(),
            );
            Ok(())
        }
        ProfileCmd::New { preset, out } => {
            let t = tweaks::Catalogue::builtin();
            let p = profile::starters(&t).into_iter().find(|p| p.optimise.preset.as_deref() == Some(preset.as_str())).ok_or_else(|| Error::Other(format!("no starting profile \"{preset}\" (standard, max-fps, minimal)")))?;
            let path = out.unwrap_or_else(|| PathBuf::from(profile::file_name(&p.name)));
            p.save(&path)?;
            println!("Wrote {}. Add apps under [apps] install = [\"brave\", \"steam\"] (ids from `motiontool apps list`).", path.display());
            Ok(())
        }
        ProfileCmd::Run { source, yes } => run(&source, dry, yes),
    }
}

fn load(source: &str) -> Result<Profile> {
    let src = Source::parse(source);
    println!("Reading {}…", src.label());
    profile::fetch(&src)
}

fn review(p: &Profile) -> Result<(fresh::Prepared, Plan)> {
    let t = tweaks::Catalogue::builtin();
    let prep = fresh::prepare(&mut |s| println!("{s}"));
    let clean_ids: Vec<String> = prep.clean_rules.iter().map(|r| r.id.clone()).collect();
    println!("\nProfile: {}{}", p.name, if p.description.is_empty() { String::new() } else { format!(" ({})", p.description) });
    for prob in profile::check(p, &prep.apps, &t, &clean_ids) {
        println!("  {} {}", if prob.severity == Severity::Warning { "WARNING:" } else { "skipped:" }, prob.text);
    }
    let plan = Plan::new(p, &prep, &t);
    Ok((prep, plan))
}

fn print_plan(plan: &Plan) {
    let mut n = 0;
    let mut step = || {
        n += 1;
        n
    };
    let t = tweaks::Catalogue::builtin();
    println!();
    if plan.restore_point {
        println!("{}. Restore point", step());
    }
    let names = |v: &[motiontool_core::apps::AppEntry]| v.iter().map(|a| a.name.clone()).collect::<Vec<_>>().join(", ");
    if !plan.runtimes.is_empty() {
        println!("{}. Runtimes ({} missing): {}", step(), plan.runtimes.len(), names(&plan.runtimes));
    }
    if !plan.apps.is_empty() {
        println!("{}. Apps ({}): {}", step(), plan.apps.len(), names(&plan.apps));
    }
    if !plan.already.is_empty() {
        println!("   already installed: {}", plan.already.join(", "));
    }
    if plan.optimise_count() > 0 {
        println!("{}. Optimise:", step());
        for id in &plan.tweaks {
            println!("   - {}", t.get(id).map(|x| x.name.as_str()).unwrap_or(id));
        }
        if let Some(p) = &plan.power {
            println!("   - power plan: {p}");
        }
        if let Some(d) = &plan.dns {
            println!("   - DNS: {d}");
        }
        if plan.services {
            println!("   - services: recommended");
        }
    }
    if !plan.already_tweaks.is_empty() {
        println!("   already set: {}", plan.already_tweaks.join(", "));
    }
    if let Some(c) = &plan.clean {
        let rules = cleaner::rules(&cleaner::Places::system());
        let n: Vec<String> = c.iter().filter_map(|id| rules.iter().find(|r| &r.id == id).map(|r| r.name.clone())).collect();
        if !n.is_empty() {
            println!("{}. Clean: {}", step(), n.join(", "));
        }
    }
    if plan.steps().is_empty() {
        println!("Nothing to do: everything in this profile is already set up.");
    }
}

pub fn run(source: &str, dry: bool, yes: bool) -> Result<()> {
    let p = load(source)?;
    let (prep, plan) = review(&p)?;
    print_plan(&plan);
    for g in prep.gpus.iter().filter(|g| g.needs_attention()) {
        println!("\nGraphics: {}: get the driver from {}", g.name, g.vendor.driver_page().unwrap_or("the maker's site"));
    }
    if plan.steps().is_empty() {
        return Ok(());
    }
    if !yes && !dry {
        println!("\nNothing done yet. Run again with --yes to go, or --dry-run to rehearse.");
        return Ok(());
    }
    let elevated = elevation::is_elevated();
    if !dry && plan.needs_admin() && !elevated {
        return Err(Error::NeedsAdmin);
    }
    println!();
    let runtimes: Vec<String> = plan.runtimes.iter().map(|a| a.name.clone()).collect();
    let apps: Vec<String> = plan.apps.iter().map(|a| a.name.clone()).collect();
    let report = fresh::run(
        &plan,
        dry,
        elevated,
        Arc::new(|| STOP.load(Ordering::Relaxed)),
        Arc::new(move |e| match e {
            Event::Step(k) => println!("== {} ==", k.title()),
            Event::Status(s) => println!("  {s}"),
            Event::App { step, index, stage } => {
                let list = if step == fresh::StepKind::Runtimes { &runtimes } else { &apps };
                let name = list.get(index).map(String::as_str).unwrap_or("?");
                match stage {
                    Stage::Done(m) => println!("  ✓ {name}: {m}"),
                    Stage::Skipped(m) => println!("  - {name}: {m}"),
                    Stage::Failed(m) => println!("  ✗ {name}: {m}"),
                    Stage::Working => println!("  … {name}"),
                    _ => {}
                }
            }
            Event::Finished(r) => {
                let mark = match r.outcome {
                    Outcome::Done => "done",
                    Outcome::Partly => "partly done",
                    Outcome::Failed(_) => "FAILED",
                    Outcome::NotRun(_) => "not run",
                };
                println!("  → {}: {} ({mark})", r.kind.title(), r.headline);
                for l in &r.lines {
                    println!("    {l}");
                }
                if let Outcome::NotRun(why) | Outcome::Failed(why) = &r.outcome {
                    println!("    {why}");
                }
            }
        }),
    );
    println!("\n{}", report.headline());
    if report.restart_suggested && !dry {
        println!("Restart Windows to finish setting up.");
    }
    println!("Every setting change is in History: `motiontool history`, undo with `motiontool undo <id>`.");
    Ok(())
}


pub fn gpus() -> Result<()> {
    let list = gpu::list()?;
    if list.is_empty() {
        println!("No graphics cards reported.");
    }
    for g in list {
        let when = g.driver_date.as_deref().map(|d| format!(" from {d}")).unwrap_or_default();
        println!("{:<44} {} driver {}{when}", g.name, g.vendor.name(), if g.no_driver { "MISSING".to_string() } else { g.driver.clone() });
        if let Some(u) = g.vendor.driver_page() {
            println!("  {}: {u}", g.vendor.page_label());
        }
    }
    Ok(())
}
