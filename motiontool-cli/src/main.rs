//! `motiontool`: MotionTool from the command line, over the same engine as the app.
//!
//! ```text
//! motiontool status
//! motiontool history [--all]
//! motiontool undo 3 4 [--dry-run] [--no-restore-point]
//! motiontool undo --all
//! motiontool restore-point create|list|enable
//! motiontool check-path "C:\Windows\System32" [--picked]
//! motiontool selftest [--dry-run]
//! motiontool apps list|detect|verify|setup-winget
//! motiontool apps install vlc git [--bundle louis-essentials] [--yes] [--dry-run]
//! motiontool apps upgrade [ids] [--yes]
//! motiontool apps uninstall ids [--yes] [--no-restore-point]
//! motiontool tweaks list|presets|show|apply|undo   (apply --preset max-fps)
//! motiontool power list|add-ultimate|add-gaming|use <plan>|remove <plan>
//! motiontool dns adapters|test|set <provider|auto> [--adapter Ethernet]
//! motiontool updates default|security|off [--yes]
//! motiontool fix [windows-update|network|system-files|winget] [--yes]
//! motiontool bench run --label Before | list | compare 1 2
//! motiontool space drives | scan C: | dupes D: --min-mb 10 | move <path> --to E: --yes
//! motiontool clean scan [--all] | run --recommended --yes | run user-temp brave-cache --yes | analyse-dism
//! motiontool uninstall list [--sort largest|used|date|name] | plan <name> | run <names> --yes | leftovers <name>
//! motiontool startup list | disable <names> --yes | enable <names> --yes
//! motiontool services list | apply [names] --yes
//! motiontool profile list | show <src> | capture --name "Gaming PC" | new max-fps | run <src> --yes
//! motiontool apply --profile gaming.motiontool.toml --yes      (src: a path, gist:<id> or a link)
//! motiontool gpu
//! motiontool desktop list | arrange --by name|colour|type|date|size|custom [--dry-run] | snapshot <name> | restore <name> | layouts
//! ```

mod apps;
mod desktop;
mod extras;
mod m6;
mod m7;
mod space;
mod tweaks;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use motiontool_core::history::{self, DiffLine, Engine};
use motiontool_core::safety::{Guard, Intent};
use motiontool_core::settings::Settings;
use motiontool_core::system::WindowsSystem;
use motiontool_core::{elevation, format, paths, restore, Error};

#[derive(Parser)]
#[command(name = "motiontool", version, about = "MotionTool: Windows optimiser, cleaner and app installer")]
struct Cli {
    /// Show what would happen and change nothing.
    #[arg(long, global = true)]
    dry_run: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Admin rights, data folder, history and settings at a glance.
    Status,
    /// List recorded changes (active ones; --all includes undone).
    History {
        #[arg(long)]
        all: bool,
        /// Show every recorded value.
        #[arg(long, short)]
        verbose: bool,
    },
    /// Undo history entries by id, or everything with --all.
    Undo {
        ids: Vec<u64>,
        #[arg(long, conflicts_with = "ids")]
        all: bool,
        /// Skip the automatic restore point.
        #[arg(long)]
        no_restore_point: bool,
    },
    /// System Restore points.
    RestorePoint {
        #[command(subcommand)]
        action: RestoreCmd,
    },
    /// Says whether MotionTool would ever delete these paths, and why not.
    CheckPath {
        paths: Vec<PathBuf>,
        /// Treat them as files you picked yourself (allowed in Documents etc.).
        #[arg(long)]
        picked: bool,
    },
    /// Tweaks: list (with state on this PC), show, apply, undo, restart-explorer.
    Tweaks {
        #[command(subcommand)]
        action: tweaks::TweaksCmd,
    },
    /// The App Installer: list, detect, install, upgrade, uninstall, verify.
    Apps {
        #[command(subcommand)]
        action: apps::AppsCmd,
    },
    /// Power plans: list, add Ultimate or MotionTool Gaming, switch, remove.
    Power {
        #[command(subcommand)]
        action: extras::PowerCmd,
    },
    /// DNS: adapters, latency test, set a provider.
    Dns {
        #[command(subcommand)]
        action: extras::DnsCmd,
    },
    /// Windows Update mode: default, security (recommended) or off.
    Updates {
        mode: String,
        #[arg(long, short)]
        yes: bool,
    },
    /// Repairs (reset Windows Update, network, SFC + DISM, winget). No id lists them.
    Fix {
        id: Option<String>,
        #[arg(long, short)]
        yes: bool,
    },
    /// Before/after checks: boot time, DPC/ISR, startup apps, RAM, processes, DNS.
    Bench {
        #[command(subcommand)]
        action: extras::BenchCmd,
    },
    /// Space Explorer: drives, scan (biggest folders/files, suggestions), duplicates, move.
    Space {
        #[command(subcommand)]
        action: space::SpaceCmd,
    },
    /// Drive Cleaner: temp files, caches, Recycle Bin, Windows.old, DISM.
    Clean {
        #[command(subcommand)]
        action: m6::CleanCmd,
    },
    /// App Uninstaller: list with size and last used, uninstall, leftovers.
    Uninstall {
        #[command(subcommand)]
        action: m6::UninstallCmd,
    },
    /// What starts with Windows; turn entries on or off.
    Startup {
        #[command(subcommand)]
        action: m6::StartupCmd,
    },
    /// Curated service recommendations.
    Services {
        #[command(subcommand)]
        action: m6::ServicesCmd,
    },
    /// Profiles: list, show, capture this PC, run the Fresh Install wizard, new.
    Profile {
        #[command(subcommand)]
        action: m7::ProfileCmd,
    },
    /// Run the Fresh Install wizard with a profile (same as `profile run`).
    Apply {
        /// A path, gist:<id>, a gist link or an https link.
        #[arg(long)]
        profile: String,
        #[arg(long, short)]
        yes: bool,
    },
    /// Graphics cards, their drivers, and the official driver pages.
    Gpu,
    /// Arrange the desktop icons (sorted, with undo), save and restore layouts.
    Desktop {
        #[command(subcommand)]
        action: desktop::DesktopCmd,
    },
    /// Apply a harmless test change under HKCU\Software\Motion\MotionTool (undo it with `undo`).
    Selftest,
}

#[derive(Subcommand)]
enum RestoreCmd {
    Create {
        #[arg(long, default_value = "Manual restore point")]
        description: String,
    },
    List,
    /// Turn on System Protection for the system drive.
    Enable,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    motiontool_core::logging::init();
    let settings = Settings::load();
    let dry = cli.dry_run || settings.dry_run;
    if dry {
        println!("(dry run: nothing will change)\n");
    }
    match run(cli.cmd, dry, &settings) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            if matches!(e, Error::NeedsAdmin) {
                eprintln!("Run this from an administrator terminal.");
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cmd: Cmd, dry: bool, settings: &Settings) -> motiontool_core::Result<()> {
    let sys = WindowsSystem;
    let eng = Engine::standard(&sys);
    match cmd {
        Cmd::Status => {
            let h = eng.load()?;
            let active = h.entries.iter().filter(|e| e.is_active()).count();
            println!("MotionTool {}", motiontool_core::VERSION);
            println!("  administrator:     {}", if elevation::is_elevated() { "yes" } else { "no (read-only)" });
            println!("  data folder:       {}", paths::data_dir().display());
            println!("  history:           {} active, {} undone", active, h.entries.len() - active);
            println!("  dry run:           {}", if settings.dry_run { "on (in settings)" } else { "off" });
            println!("  restore points:    {}", if settings.auto_restore_point { "automatic" } else { "off" });
            println!("  permanent delete:  {}", if settings.allow_permanent_delete { "allowed" } else { "off (Recycle Bin only)" });
        }
        Cmd::History { all, verbose } => {
            let h = eng.load()?;
            let mut list: Vec<_> = h.entries.iter().filter(|e| all || e.is_active()).collect();
            list.sort_by_key(|e| std::cmp::Reverse(e.id));
            if list.is_empty() {
                println!("No changes recorded.");
            }
            for e in list {
                let state = if e.pending {
                    "interrupted"
                } else if e.is_active() {
                    "active"
                } else {
                    "undone"
                };
                println!("#{:<4} {:<11} {}  {}  ({})", e.id, state, e.time.get(..16).unwrap_or(&e.time).replace('T', " "), e.title, format::count(e.changes.len(), "change", "changes"));
                if verbose {
                    for c in &e.changes {
                        println!("        {}", c.action.label());
                    }
                }
            }
        }
        Cmd::Undo { ids, all, no_restore_point } => {
            let ids: Vec<u64> = if all { eng.load()?.entries.iter().filter(|e| e.is_active()).map(|e| e.id).collect() } else { ids };
            if ids.is_empty() {
                println!("Nothing to undo. Give entry ids (see `motiontool history`) or --all.");
                return Ok(());
            }
            let preview = eng.undo(&ids, true)?;
            print_diff(&preview.diff);
            if dry {
                println!("\nDry run: would undo {}.", format::count(preview.diff.len(), "change", "changes"));
                return Ok(());
            }
            let needs_admin = preview.diff.iter().any(|d| d.needs_admin);
            if needs_admin && !elevation::is_elevated() {
                return Err(Error::NeedsAdmin);
            }
            if settings.auto_restore_point && needs_admin && !no_restore_point {
                println!("\nCreating a restore point…");
                match restore::create("Before undo", false) {
                    Ok(_) => println!("Restore point created."),
                    Err(e) => return Err(Error::Other(format!("{e} (use --no-restore-point to go ahead without one)"))),
                }
            }
            let out = eng.undo(&ids, false)?;
            for w in &out.warnings {
                println!("note: {w}");
            }
            for f in &out.failures {
                eprintln!("failed: {f}");
            }
            println!("\nUndid {}.", format::count(out.diff.len() - out.failures.len(), "change", "changes"));
            if !out.failures.is_empty() {
                return Err(Error::Other("some settings couldn't be put back".into()));
            }
        }
        Cmd::RestorePoint { action } => match action {
            RestoreCmd::Create { description } => {
                println!("Creating a restore point (this can take a minute)…");
                match restore::create(&description, dry)? {
                    restore::Outcome::Created { description } => println!("Created: {description}"),
                    restore::Outcome::WouldCreate { description } => println!("Would create: {description}"),
                }
            }
            RestoreCmd::List => {
                let points = restore::list()?;
                if points.is_empty() {
                    println!("No restore points.");
                }
                for p in points {
                    println!("{:>5}  {}  {}", p.sequence, p.created, p.description);
                }
            }
            RestoreCmd::Enable => {
                restore::enable_protection(dry)?;
                println!("System Protection is on for {}{}", restore::system_drive(), if dry { " (dry run)" } else { "" });
            }
        },
        Cmd::CheckPath { paths, picked } => {
            let guard = Guard::system();
            let intent = if picked { Intent::ExplicitFile } else { Intent::Automatic };
            for p in paths {
                let abs = std::path::absolute(&p).unwrap_or(p.clone());
                match guard.check(&abs, intent) {
                    Ok(()) => println!("allowed    {}", abs.display()),
                    Err(why) => println!("PROTECTED  {}  ({why})", abs.display()),
                }
            }
        }
        Cmd::Apps { action } => apps::run(action, dry, settings)?,
        Cmd::Tweaks { action } => tweaks::run(action, dry, settings)?,
        Cmd::Power { action } => extras::power(action, dry)?,
        Cmd::Dns { action } => extras::dns(action, dry)?,
        Cmd::Updates { mode, yes } => extras::updates(&mode, dry, yes, settings)?,
        Cmd::Fix { id, yes } => extras::fix(id, dry, yes)?,
        Cmd::Bench { action } => extras::bench(action)?,
        Cmd::Space { action } => space::run(action, dry)?,
        Cmd::Clean { action } => m6::clean(action, dry)?,
        Cmd::Uninstall { action } => m6::uninstall(action, dry)?,
        Cmd::Startup { action } => m6::startup(action, dry)?,
        Cmd::Services { action } => m6::services(action, dry)?,
        Cmd::Profile { action } => m7::profile(action, dry, settings)?,
        Cmd::Apply { profile, yes } => m7::run(&profile, dry, yes)?,
        Cmd::Gpu => m7::gpus()?,
        Cmd::Desktop { action } => desktop::run(action, dry, settings)?,
        Cmd::Selftest => {
            let out = eng.apply("Undo engine test", "cli", &history::self_test_actions(), dry)?;
            print_diff(&out.diff);
            match out.entry_id {
                Some(id) => println!("\nRecorded as #{id}. Undo with:  motiontool undo {id}"),
                None if dry => println!("\nDry run: nothing written."),
                None => println!("\nAlready set; nothing changed."),
            }
        }
    }
    Ok(())
}

fn print_diff(lines: &[DiffLine]) {
    for l in lines {
        let mark = if l.unchanged { " " } else { "~" };
        println!("{mark} {}", l.target);
        println!("    {}  →  {}", l.before, l.after);
        if let Some(n) = &l.note {
            println!("    ({n})");
        }
    }
}
