//! `motiontool apps …`: the App Installer from the command line.

use std::sync::Arc;

use clap::Subcommand;
use motiontool_core::apps::detect::{self, Detected};
use motiontool_core::apps::engine::{self, Job, Op, Stage};
use motiontool_core::apps::{winget, Catalogue, Method};
use motiontool_core::settings::Settings;
use motiontool_core::{restore, Error, Result};

#[derive(Subcommand)]
pub enum AppsCmd {
    /// The catalogue (built in plus your custom-apps.toml).
    List {
        #[arg(long)]
        category: Option<String>,
    },
    /// Which catalogue apps are installed, and which have updates.
    Detect,
    /// Install apps by id, or a whole bundle. Already installed apps are skipped.
    Install {
        ids: Vec<String>,
        /// e.g. louis-essentials
        #[arg(long)]
        bundle: Option<String>,
        /// Go ahead without asking (otherwise only the plan is shown).
        #[arg(long, short)]
        yes: bool,
    },
    /// Update apps through winget (no ids: everything with an update).
    Upgrade {
        ids: Vec<String>,
        #[arg(long, short)]
        yes: bool,
    },
    /// Uninstall apps through winget.
    Uninstall {
        ids: Vec<String>,
        #[arg(long, short)]
        yes: bool,
        #[arg(long)]
        no_restore_point: bool,
    },
    /// Check every winget id in the catalogue with `winget show` (read-only).
    Verify,
    /// Register or install winget (App Installer) if it's missing.
    SetupWinget,
}

pub fn run(cmd: AppsCmd, dry: bool, settings: &Settings) -> Result<()> {
    let (cat, problems) = Catalogue::load();
    for p in &problems {
        eprintln!("warning: {p}");
    }
    match cmd {
        AppsCmd::List { category } => {
            for c in cat.categories() {
                if category.as_ref().is_some_and(|x| !x.eq_ignore_ascii_case(&c)) {
                    continue;
                }
                println!("{c}");
                for a in cat.apps.iter().filter(|a| a.category == c) {
                    let how = match a.method() {
                        Method::Winget(id) => format!("winget {id}"),
                        Method::Direct(f) => format!("download {}", motiontool_core::apps::catalogue::https_host(&f.url).unwrap_or_default()),
                        Method::Unavailable => "NEEDS URL".into(),
                    };
                    println!("  {:<22} {:<28} {}", a.id, a.name, how);
                }
            }
            for b in &cat.bundles {
                println!("\nbundle {} ({}): {}", b.id, b.name, b.apps.join(", "));
            }
        }
        AppsCmd::Detect => {
            let d = detect::detect(&cat);
            print_detected(&cat, &d);
        }
        AppsCmd::Verify => {
            if winget::version().is_none() {
                return Err(Error::Other("winget isn't available (try `motiontool apps setup-winget`)".into()));
            }
            let mut bad = 0;
            for a in &cat.apps {
                match (&a.winget, a.needs_url) {
                    (Some(id), _) => match winget::show(id) {
                        Ok(info) if info.id.eq_ignore_ascii_case(id) => println!("  ok      {:<28} {} {}", id, info.name, info.version),
                        Ok(info) => {
                            bad += 1;
                            println!("  DIFFERS {:<28} winget returned {}", id, info.id)
                        }
                        Err(e) => {
                            bad += 1;
                            println!("  MISSING {:<28} {e}", id)
                        }
                    },
                    (None, true) => println!("  needs URL  {}: {}", a.name, a.note.as_deref().unwrap_or("")),
                    (None, false) => println!("  download   {}", a.name),
                }
            }
            if bad > 0 {
                return Err(Error::Other(format!("{bad} winget id(s) didn't verify")));
            }
        }
        AppsCmd::SetupWinget => println!("{}", winget::repair(dry)?),
        AppsCmd::Install { mut ids, bundle, yes } => {
            if let Some(b) = bundle {
                let b = cat.bundles.iter().find(|x| x.id == b || x.name.eq_ignore_ascii_case(&b)).ok_or_else(|| Error::Other(format!("no bundle \"{b}\"")))?;
                ids.extend(b.apps.iter().cloned());
            }
            let d = detect::detect(&cat);
            ids.retain(|id| {
                let skip = d.installed.contains_key(id);
                if skip {
                    println!("  {id}: already installed, skipped");
                }
                !skip
            });
            queue(&cat, Op::Install, ids, yes, dry, false)?;
        }
        AppsCmd::Upgrade { mut ids, yes } => {
            if ids.is_empty() {
                let d = detect::detect(&cat);
                ids = cat.apps.iter().filter(|a| d.updates.contains_key(&a.id)).map(|a| a.id.clone()).collect();
                if ids.is_empty() {
                    println!("Everything in the catalogue is up to date.");
                    return Ok(());
                }
            }
            queue(&cat, Op::Upgrade, ids, yes, dry, false)?;
        }
        AppsCmd::Uninstall { ids, yes, no_restore_point } => {
            let rp = settings.auto_restore_point && !no_restore_point && ids.len() > 1;
            queue(&cat, Op::Uninstall, ids, yes, dry, rp)?;
        }
    }
    Ok(())
}

fn print_detected(cat: &Catalogue, d: &Detected) {
    if let Some(p) = &d.winget_problem {
        eprintln!("warning: couldn't ask winget ({p}); registry results only");
    }
    for a in &cat.apps {
        let state = match d.installed.get(&a.id) {
            Some(i) => {
                let via = if i.via_winget { "winget" } else { "registry" };
                match d.updates.get(&a.id) {
                    Some(v) => format!("installed {} ({via}), update {v}", i.version),
                    None => format!("installed {} ({via})", i.version),
                }
            }
            None => "-".into(),
        };
        println!("  {:<28} {}", a.name, state);
    }
}

fn queue(cat: &Catalogue, op: Op, ids: Vec<String>, yes: bool, dry: bool, restore_first: bool) -> Result<()> {
    let mut jobs = Vec::new();
    for id in &ids {
        let a = cat.get(id).ok_or_else(|| Error::Other(format!("no app \"{id}\" in the catalogue (see `motiontool apps list`)")))?;
        jobs.push(Job { app: a.clone(), op });
    }
    if jobs.is_empty() {
        println!("Nothing to do.");
        return Ok(());
    }
    println!("{} {} app(s):", op.verb(), jobs.len());
    for j in &jobs {
        println!("  {:<28} {}", j.app.name, engine::plan_line(j));
    }
    if !yes && !dry {
        println!("\nNothing done yet. Run again with --yes to go ahead, or --dry-run to rehearse.");
        return Ok(());
    }
    if restore_first {
        println!("Creating a restore point first…");
        restore::create(&format!("Before uninstalling {} apps", jobs.len()), dry)?;
    }
    let names: Vec<String> = jobs.iter().map(|j| j.app.name.clone()).collect();
    let names = Arc::new(names);
    let n2 = names.clone();
    let summary = engine::run(
        &jobs,
        Arc::new(engine::RealBackend),
        dry,
        Arc::new(|| false),
        Arc::new(move |i, st| {
            let line = match &st {
                Stage::Downloading(Some(f)) if (f * 100.0) as i32 % 25 != 0 => return,
                Stage::Downloading(Some(f)) => format!("downloading {}%", (f * 100.0) as i32),
                Stage::Downloading(None) => "downloading".into(),
                Stage::Downloaded => "downloaded".into(),
                Stage::Verifying => "checking".into(),
                Stage::Working => "working".into(),
                Stage::Done(m) => format!("done: {m}"),
                Stage::Skipped(m) => format!("skipped: {m}"),
                Stage::Failed(m) => format!("FAILED: {m}"),
                Stage::Cancelled => "cancelled".into(),
                Stage::Queued => return,
            };
            println!("  {:<28} {line}", n2[i]);
        }),
    );
    println!("\n{}{}", if dry { "Dry run: " } else { "" }, summary.headline(op));
    if summary.failed > 0 {
        return Err(Error::Other(format!("{} app(s) failed", summary.failed)));
    }
    Ok(())
}
