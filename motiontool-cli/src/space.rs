//! `motiontool space …`: Space Explorer from the command line.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use clap::Subcommand;
use motiontool_core::safety::Guard;
use motiontool_core::space::{self, actions, dupes, find, Method, Tree, ROOT};
use motiontool_core::{format, Result};

#[derive(Subcommand)]
pub enum SpaceCmd {
    /// Drives with used and free space.
    Drives,
    /// Scan a drive or folder: biggest folders, largest files, space by type, suggestions.
    Scan {
        /// e.g. C:\ or D:\Games
        path: PathBuf,
        /// How many folders and files to list.
        #[arg(long, default_value_t = 15)]
        top: usize,
    },
    /// Find duplicate files below a drive or folder.
    Dupes {
        path: PathBuf,
        /// Smallest file to compare, in MB.
        #[arg(long, default_value_t = 1)]
        min_mb: u64,
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// Move a file or folder to another drive or folder.
    Move {
        path: PathBuf,
        #[arg(long)]
        to: PathBuf,
        #[arg(long, short)]
        yes: bool,
    },
}

fn now() -> u32 {
    chrono::Utc::now().timestamp().max(0) as u32
}

fn scan(path: &std::path::Path) -> Result<Tree> {
    let cancel = AtomicBool::new(false);
    let mut last = String::new();
    let t = space::scan(path, &cancel, &mut |p| {
        let line = format!("{}: {} files", p.phase, p.files);
        if line != last {
            eprint!("\r{line:<60}");
            last = line;
        }
    })?;
    eprintln!("\r{:<60}", "");
    Ok(t)
}

fn summary(t: &Tree) {
    let r = t.node(ROOT);
    let how = match t.method {
        Method::Mft => "MFT",
        Method::Walk => "folder walk",
    };
    println!("{}: {} ({} on disk) in {} files, scanned in {:.1} s ({how})", t.root_path.display(), format::bytes(r.size), format::bytes(r.alloc), r.files, t.scan_ms as f64 / 1000.0);
    if t.unreadable > 0 {
        println!("  {} folders couldn't be read (no access){}", t.unreadable, if t.method == Method::Walk { "; run as admin for everything" } else { "" });
    }
    for n in &t.notes {
        println!("  note: {n}");
    }
}

pub fn run(cmd: SpaceCmd, dry: bool) -> Result<()> {
    match cmd {
        SpaceCmd::Drives => {
            for d in space::drives() {
                let pct = if d.total > 0 { d.used() as f64 * 100.0 / d.total as f64 } else { 0.0 };
                println!("{:<24} {:<6} {:>9} used of {:>9}  ({pct:.0}%), {} free", d.title(), d.file_system, format::bytes(d.used()), format::bytes(d.total), format::bytes(d.free));
            }
        }
        SpaceCmd::Scan { path, top } => {
            let t = scan(&path)?;
            summary(&t);
            let total = t.node(ROOT).alloc.max(1);
            println!("\nBiggest folders and files at the top:");
            for &c in t.children(ROOT).iter().take(top) {
                let n = t.node(c);
                println!("  {:>9}  {:>5.1}%  {}{}", format::bytes(n.alloc), n.alloc as f64 * 100.0 / total as f64, t.name(c), if n.is_dir() { "\\" } else { "" });
            }
            println!("\nLargest files:");
            for id in find::largest(&t, ROOT, &find::Filter::default(), top, now()) {
                println!("  {:>9}  {}", format::bytes(t.node(id).size), t.path(id).display());
            }
            println!("\nBy type:");
            for (k, bytes, n) in find::by_kind(&t, ROOT).into_iter().take(8) {
                println!("  {:>9}  {:<20} {n} files", format::bytes(bytes), k.label());
            }
            let s = find::suggestions(&t, &find::Places::system(), now());
            if !s.is_empty() {
                println!("\nSuggestions:");
                for s in s {
                    println!("  {:>9}  {} ({})", format::bytes(s.bytes), s.title, format::count(s.items.len(), "item", "items"));
                }
            }
        }
        SpaceCmd::Dupes { path, min_mb, top } => {
            let t = scan(&path)?;
            summary(&t);
            let cancel = AtomicBool::new(false);
            let opts = dupes::Options { min_size: min_mb << 20, ..Default::default() };
            let groups = dupes::find(&t, ROOT, &opts, &cancel, &mut |p| eprint!("\r{}: {:<50}", p.phase, p.current))?;
            eprintln!("\r{:<80}", "");
            let wasted: u64 = groups.iter().map(|g| g.wasted()).sum();
            println!("{} groups of duplicates; {} could be freed by keeping one of each.", groups.len(), format::bytes(wasted));
            for g in groups.iter().take(top) {
                println!("\n  {} × {} ({} extra)", g.files.len(), format::bytes(g.size), format::bytes(g.wasted()));
                for &id in &g.files {
                    println!("    {}", t.path(id).display());
                }
            }
        }
        SpaceCmd::Move { path, to, yes } => {
            let target = actions::move_target(&path, &to)?;
            println!("{} -> {}", path.display(), target.display());
            if !yes && !dry {
                println!("Nothing done yet. Run again with --yes to move it.");
                return Ok(());
            }
            let guard = Guard::system();
            let done = actions::move_to(&path, &to, &guard, dry)?;
            println!("{} {}", if dry { "Would move to" } else { "Moved to" }, done.display());
        }
    }
    Ok(())
}


