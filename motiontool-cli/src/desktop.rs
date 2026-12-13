//! `motiontool desktop …`: the Desktop page from the command line.
//!
//! Arranging and restoring go through History (one entry each), so
//! `motiontool undo <id>` puts the icons back. Nothing on disk is touched.

use std::collections::HashMap;

use clap::Subcommand;
use motiontool_core::desktop::store::Layouts;
use motiontool_core::desktop::win::{self, WinShell};
use motiontool_core::desktop::{self, Corner, Fill, Mode, Options, Shell, Snapshot};
use motiontool_core::history::{Action, Engine};
use motiontool_core::settings::Settings;
use motiontool_core::system::WindowsSystem;
use motiontool_core::{Error, Result};

#[derive(Subcommand)]
pub enum DesktopCmd {
    /// Every desktop icon with its kind and grid cell.
    List {
        /// Also show each icon's position in pixels and the grid's geometry.
        #[arg(long)]
        positions: bool,
    },
    /// Arrange the icons on the primary monitor (undo with `motiontool undo <id>`).
    Arrange {
        /// name, colour, type, date, size or custom.
        #[arg(long = "by", default_value = "name")]
        by: String,
        /// Z–A, oldest first or smallest first.
        #[arg(long)]
        reverse: bool,
        /// columns (down, Windows' default) or rows (across).
        #[arg(long)]
        fill: Option<String>,
        /// left or right: which top corner to start from.
        #[arg(long)]
        corner: Option<String>,
        /// One empty cell between groups.
        #[arg(long)]
        gaps: bool,
        /// Also bring icons from other monitors onto the primary one.
        #[arg(long)]
        bring_others: bool,
    },
    /// Save where every icon is now under a name.
    Snapshot { name: String },
    /// Put the icons back as a saved layout had them.
    Restore { name: String },
    /// Saved layouts.
    Layouts,
}

pub fn run(cmd: DesktopCmd, dry: bool, settings: &Settings) -> Result<()> {
    match cmd {
        DesktopCmd::List { positions } => list(positions),
        DesktopCmd::Arrange { by, reverse, fill, corner, gaps, bring_others } => {
            let mut o = settings.desktop.clone();
            o.mode = Mode::parse(&by).ok_or_else(|| Error::Other(format!("unknown sort \"{by}\": name, colour, type, date, size or custom")))?;
            o.reverse = reverse || matches!(by.to_ascii_lowercase().as_str(), "z-a" | "za");
            if let Some(f) = fill {
                o.fill = if f.starts_with('r') { Fill::Rows } else { Fill::Columns };
            }
            if let Some(c) = corner {
                o.corner = if c.ends_with("right") { Corner::TopRight } else { Corner::TopLeft };
            }
            o.gaps |= gaps;
            o.bring_others |= bring_others;
            arrange(&o, dry)
        }
        DesktopCmd::Snapshot { name } => {
            let snap = Snapshot::of(&WinShell.read()?);
            let mut l = Layouts::load()?;
            let n = snap.items.len();
            l.put(&name, snap);
            l.save()?;
            println!("Saved \"{}\" ({n} icons) in {}.", name.trim(), desktop::store::layouts_file().display());
            Ok(())
        }
        DesktopCmd::Restore { name } => {
            let l = Layouts::load()?;
            let saved = l.get(&name).ok_or_else(|| Error::Other(format!("no saved layout \"{name}\" (see `motiontool desktop layouts`)")))?;
            let desk = WinShell.read()?;
            let r = desktop::restore_plan(&desk, &saved.snapshot, settings.desktop.recycle_top_right);
            println!("Restoring \"{}\" (saved {}).", saved.name, saved.saved);
            if r.missing > 0 {
                println!("  {} icon(s) in the layout aren't on the desktop any more: skipped.", r.missing);
            }
            if r.added > 0 {
                println!("  {} new icon(s) go into the next free cells.", r.added);
            }
            record(&format!("Restore desktop layout \"{}\"", saved.name), &saved.snapshot, dry)
        }
        DesktopCmd::Layouts => {
            let l = Layouts::load()?;
            if l.list.is_empty() {
                println!("No saved layouts. Save one with `motiontool desktop snapshot <name>`.");
            }
            for n in &l.list {
                println!("{:<28} {} icons   saved {}", n.name, n.snapshot.items.len(), n.saved);
            }
            Ok(())
        }
    }
}

fn list(positions: bool) -> Result<()> {
    let d = WinShell.read()?;
    let g = &d.grid;
    if positions {
        println!("work area {:?}, first cell at {:?}, whole screen {:?}", g.work, g.origin, d.screen);
    }
    println!(
        "{} icons. Grid {} x {} cells of {} x {} px on the primary monitor; auto arrange {}, align to grid {}.\n",
        d.items.len(),
        g.cols(),
        g.rows(),
        g.spacing.x,
        g.spacing.y,
        if d.flags.auto_arrange { "on" } else { "off" },
        if d.flags.snap_to_grid { "on" } else { "off" }
    );
    let mut items: Vec<_> = d.items.iter().collect();
    items.sort_by_key(|i| g.cell_of(i.pos).map(|c| (c.col, c.row)).unwrap_or((usize::MAX, 0)));
    for i in items {
        let cell = g.cell_of(i.pos).map(|c| format!("col {:>2}, row {:>2}", c.col + 1, c.row + 1)).unwrap_or_else(|| "other monitor".into());
        let px = if positions { format!("   ({}, {})", i.pos.x, i.pos.y) } else { String::new() };
        println!("{:<36} {:<13} {cell}{px}", i.name, i.kind.label());
    }
    Ok(())
}

fn arrange(o: &Options, dry: bool) -> Result<()> {
    let d = WinShell.read()?;
    let colours: HashMap<_, _> = if o.mode == Mode::Colour {
        println!("Reading icon colours…");
        win::look(&d.items, 48, false, &|_, _| {}).1
    } else {
        HashMap::new()
    };
    let plan = desktop::plan(&d, o, &colours);
    println!("Arranging {} icons by {}{}:", plan.cells.len(), o.mode.label(), if o.reverse { " (reversed)" } else { "" });
    for m in &plan.moves {
        let from = m.from_cell.map(|c| format!("col {}, row {}", c.col + 1, c.row + 1)).unwrap_or_else(|| "other monitor".into());
        println!("  {:<36} {from:<16} →  col {}, row {}", m.name, m.to_cell.col + 1, m.to_cell.row + 1);
    }
    if plan.moves.is_empty() {
        println!("  Already in that order.");
    }
    if plan.left_elsewhere > 0 {
        println!("  {} icon(s) on other monitors stay where they are (--bring-others to include them).", plan.left_elsewhere);
    }
    if !plan.overflow.is_empty() {
        println!("  {} icon(s) don't fit on the grid and stay where they are.", plan.overflow.len());
    }
    if d.flags.auto_arrange {
        println!("  \"Auto arrange icons\" will be turned off (Windows would pile them back on the left).");
    }
    record(&format!("Arrange desktop by {}", o.mode.label()), &plan.target, dry)
}

fn record(title: &str, snap: &Snapshot, dry: bool) -> Result<()> {
    let sys = WindowsSystem;
    let eng = Engine::standard(&sys);
    let out = eng.apply(title, "desktop", &[Action::DesktopLayout { snapshot: snap.to_json() }], dry)?;
    match out.entry_id {
        Some(id) => println!("\nDone. Recorded as #{id}: `motiontool undo {id}` puts every icon back."),
        None if dry => println!("\nDry run: no icon moved."),
        None => println!("\nNothing to change."),
    }
    Ok(())
}
