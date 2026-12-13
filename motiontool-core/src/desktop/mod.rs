//! The desktop organiser: reads where every desktop icon sits, works out a
//! tidy arrangement (A–Z, colour, type, date, size or a custom order) on the
//! primary monitor's icon grid, and moves the icons there in one batch.
//!
//! Only positions in the desktop view change: no file or shortcut is ever
//! moved, renamed or deleted. Every arrangement is a History entry
//! ([`crate::history::Action::DesktopLayout`]) holding the new layout, with the
//! previous one as its "before", so it can be undone like any other change.
//!
//! The shell sits behind [`Shell`]: [`win::WinShell`] talks to Explorer's
//! desktop view (`IFolderView2`), and [`memory::MemShell`] is an in-memory
//! desktop for the tests.

pub mod colour;
pub mod memory;
pub mod store;
#[cfg(windows)]
pub mod win;

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

pub use colour::Colour;

/// The Recycle Bin's parsing name (its known folder id), never its (translated) display name.
pub const RECYCLE_BIN: &str = "::{645FF040-5081-101B-9F08-00AA002F954E}";

/// A point in the desktop view's coordinates (physical pixels, origin at the
/// top-left of the virtual screen).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct P {
    pub x: i32,
    pub y: i32,
}

impl P {
    pub const fn new(x: i32, y: i32) -> P {
        P { x, y }
    }
}

/// A rectangle in view coordinates (right and bottom exclusive).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct R {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl R {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub fn contains(&self, p: P) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A `.lnk` shortcut (apps, mostly).
    App,
    Folder,
    File,
    /// A `.url` internet shortcut.
    Link,
    /// Recycle Bin, This PC, Control Panel, network…
    System,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::App => "App shortcut",
            Kind::Folder => "Folder",
            Kind::File => "File",
            Kind::Link => "Web link",
            Kind::System => "System icon",
        }
    }

    /// From a parsing name: `::{CLSID}` is a system item; otherwise the file system decides.
    pub fn of(parsing: &str, is_dir: bool) -> Kind {
        let lower = parsing.to_ascii_lowercase();
        if parsing.starts_with("::") || !(lower.contains(":\\") || lower.starts_with("\\\\")) {
            Kind::System
        } else if is_dir {
            Kind::Folder
        } else if lower.ends_with(".lnk") || lower.ends_with(".appref-ms") {
            Kind::App
        } else if lower.ends_with(".url") || lower.ends_with(".website") {
            Kind::Link
        } else {
            Kind::File
        }
    }
}

/// One icon on the desktop.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// What the desktop shows ("Steam", "Recycle Bin").
    pub name: String,
    /// The shell's parsing name: a full path, or `::{CLSID}` for system items. Unique.
    pub parsing: String,
    pub kind: Kind,
    /// Seconds since 1970; None for system items.
    pub modified: Option<i64>,
    /// Bytes, files only.
    pub size: Option<u64>,
    /// Top-left of the icon's cell in view coordinates.
    pub pos: P,
}

impl Item {
    pub fn is_recycle_bin(&self) -> bool {
        self.parsing.eq_ignore_ascii_case(RECYCLE_BIN)
    }

    /// Lower-case extension without the dot ("pdf"); empty for folders and system items.
    pub fn ext(&self) -> String {
        if matches!(self.kind, Kind::Folder | Kind::System) {
            return String::new();
        }
        let file = self.parsing.rsplit(['\\', '/']).next().unwrap_or("");
        match file.rsplit_once('.') {
            Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
            _ => String::new(),
        }
    }

    /// The name used for sorting: a trailing ".lnk" (shown when Windows shows extensions) is ignored.
    pub fn sort_name(&self) -> &str {
        let n = self.name.as_str();
        if n.len() > 4 && n[n.len() - 4..].eq_ignore_ascii_case(".lnk") {
            &n[..n.len() - 4]
        } else {
            n
        }
    }
}

/// "Auto arrange icons" and "Align icons to grid".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flags {
    pub auto_arrange: bool,
    pub snap_to_grid: bool,
}

impl Flags {
    /// What an arrangement needs: auto arrange off (or Windows piles everything
    /// back on the left) and align to grid on.
    pub const ARRANGED: Flags = Flags { auto_arrange: false, snap_to_grid: true };
}

/// The icon grid on the primary monitor.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Grid {
    /// The primary monitor's work area (without the taskbar or an app bar like MotionBar).
    pub work: R,
    /// One cell (`IFolderView::GetSpacing`).
    pub spacing: P,
    /// Top-left of the first cell.
    pub origin: P,
}

/// A cell: column and row, counted from the top-left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cell {
    pub col: usize,
    pub row: usize,
}

impl Grid {
    /// The grid for a work area, its first cell lined up with the icons already
    /// there (Windows keeps a small margin inside the work area).
    pub fn infer(work: R, spacing: P, positions: &[P]) -> Grid {
        let sx = spacing.x.max(1);
        let sy = spacing.y.max(1);
        let on: Vec<P> = positions.iter().copied().filter(|p| work.contains(*p)).collect();
        let off = |vals: Vec<i32>, s: i32| -> i32 {
            if vals.is_empty() {
                return 0;
            }
            // The most common remainder (icons that were dragged off-grid don't sway it).
            let mut count: HashMap<i32, usize> = HashMap::new();
            for v in vals {
                *count.entry(v.rem_euclid(s)).or_default() += 1;
            }
            let best = count.iter().max_by_key(|(r, n)| (**n, -**r)).map(|(r, _)| *r).unwrap_or(0);
            // A remainder near a full cell is a small negative margin.
            if best > s / 2 {
                best - s
            } else {
                best
            }
        };
        let ox = off(on.iter().map(|p| p.x - work.left).collect(), sx);
        let oy = off(on.iter().map(|p| p.y - work.top).collect(), sy);
        Grid { work, spacing: P::new(sx, sy), origin: P::new(work.left + ox.max(0), work.top + oy.max(0)) }
    }

    pub fn cols(&self) -> usize {
        ((self.work.right - self.origin.x) / self.spacing.x.max(1)).max(1) as usize
    }

    pub fn rows(&self) -> usize {
        ((self.work.bottom - self.origin.y) / self.spacing.y.max(1)).max(1) as usize
    }

    pub fn pos(&self, c: Cell) -> P {
        P::new(self.origin.x + c.col as i32 * self.spacing.x, self.origin.y + c.row as i32 * self.spacing.y)
    }

    /// The nearest cell, or None when the point isn't on the primary monitor's work area.
    pub fn cell_of(&self, p: P) -> Option<Cell> {
        if !self.work.contains(p) {
            return None;
        }
        let near = |v: i32, o: i32, s: i32, n: usize| -> usize { (((v - o) as f32 / s.max(1) as f32).round().max(0.0) as usize).min(n - 1) };
        Some(Cell { col: near(p.x, self.origin.x, self.spacing.x, self.cols()), row: near(p.y, self.origin.y, self.spacing.y, self.rows()) })
    }

    pub fn top_right(&self) -> Cell {
        Cell { col: self.cols() - 1, row: 0 }
    }

    /// Every cell in fill order from the start corner.
    pub fn order(&self, fill: Fill, corner: Corner) -> Vec<Cell> {
        let (cols, rows) = (self.cols(), self.rows());
        let col_at = |i: usize| if corner == Corner::TopRight { cols - 1 - i } else { i };
        let mut out = Vec::with_capacity(cols * rows);
        match fill {
            Fill::Columns => {
                for c in 0..cols {
                    for r in 0..rows {
                        out.push(Cell { col: col_at(c), row: r });
                    }
                }
            }
            Fill::Rows => {
                for r in 0..rows {
                    for c in 0..cols {
                        out.push(Cell { col: col_at(c), row: r });
                    }
                }
            }
        }
        out
    }
}

/// Everything about the desktop that arranging needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Desktop {
    pub items: Vec<Item>,
    pub grid: Grid,
    pub flags: Flags,
    /// The whole virtual screen in view coordinates (all monitors), for the preview.
    pub screen: R,
}

impl Desktop {
    pub fn find(&self, parsing: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.parsing.eq_ignore_ascii_case(parsing))
    }

    /// Items that sit on another monitor (or outside the work area).
    pub fn elsewhere(&self) -> Vec<&Item> {
        self.items.iter().filter(|i| !self.grid.work.contains(i.pos)).collect()
    }
}

/// Reaching the real (or a pretend) desktop.
pub trait Shell {
    /// Every icon with its position, the grid and the view flags.
    fn read(&self) -> Result<Desktop>;
    /// Moves icons (by parsing name) in one batch, then sets the flags if given.
    /// Names that aren't on the desktop any more are ignored.
    fn place(&self, moves: &[(String, P)], flags: Option<Flags>) -> Result<()>;
}

// ---------------------------------------------------------------- sorting

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Alphabetical,
    Colour,
    Type,
    Date,
    Size,
    Custom,
}

impl Mode {
    pub const ALL: [Mode; 6] = [Mode::Alphabetical, Mode::Colour, Mode::Type, Mode::Date, Mode::Size, Mode::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Alphabetical => "A–Z",
            Mode::Colour => "Colour",
            Mode::Type => "Type",
            Mode::Date => "Date modified",
            Mode::Size => "Size",
            Mode::Custom => "Custom",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Mode::Alphabetical => "name",
            Mode::Colour => "colour",
            Mode::Type => "type",
            Mode::Date => "date",
            Mode::Size => "size",
            Mode::Custom => "custom",
        }
    }

    pub fn parse(s: &str) -> Option<Mode> {
        let s = s.to_ascii_lowercase();
        Mode::ALL.into_iter().find(|m| m.slug() == s || m.label().eq_ignore_ascii_case(&s)).or(match s.as_str() {
            "alphabetical" | "a-z" | "az" | "z-a" | "za" => Some(Mode::Alphabetical),
            "color" => Some(Mode::Colour),
            "modified" => Some(Mode::Date),
            _ => None,
        })
    }
}

/// Down the columns (Windows' own way) or across the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Fill {
    #[default]
    Columns,
    Rows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
}

/// How to arrange (remembered in Settings).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub mode: Mode,
    /// Z–A, oldest first, smallest first.
    pub reverse: bool,
    pub fill: Fill,
    pub corner: Corner,
    /// One empty cell between groups (type, colour band, first letter).
    pub gaps: bool,
    /// Items (parsing names) that stay in their current cell.
    pub pinned: Vec<String>,
    /// The Custom order (parsing names); anything not listed follows A–Z.
    pub custom: Vec<String>,
    /// The Recycle Bin always goes in the top-right cell.
    pub recycle_top_right: bool,
    /// Also bring icons from other monitors onto the primary one.
    pub bring_others: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { mode: Mode::Alphabetical, reverse: false, fill: Fill::Columns, corner: Corner::TopLeft, gaps: false, pinned: Vec::new(), custom: Vec::new(), recycle_top_right: true, bring_others: false }
    }
}

/// "App 2" before "App 10", ignoring case.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    n.push(c);
                    x.next();
                }
                let mut m = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    m.push(d);
                    y.next();
                }
                let (nt, mt) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = nt.len().cmp(&mt.len()).then_with(|| nt.cmp(mt));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn by_name(a: &Item, b: &Item) -> Ordering {
    natural_cmp(a.sort_name(), b.sort_name()).then_with(|| a.parsing.cmp(&b.parsing))
}

/// The group an item belongs to for "group gaps" (and the preview's legend).
pub fn group_of(item: &Item, mode: Mode, colours: &HashMap<String, Colour>) -> String {
    match mode {
        Mode::Alphabetical => match item.sort_name().chars().next() {
            Some(c) if c.is_alphabetic() => c.to_uppercase().collect(),
            Some(_) => "#".into(),
            None => String::new(),
        },
        Mode::Colour => colours.get(&item.parsing).map(|c| c.band().to_string()).unwrap_or_else(|| "?".into()),
        Mode::Type => type_rank(item).0.to_string(),
        Mode::Date | Mode::Size | Mode::Custom => String::new(),
    }
}

/// Apps → folders (and system icons) → files (by extension) → web links.
fn type_rank(i: &Item) -> (u8, String) {
    match i.kind {
        Kind::App => (0, String::new()),
        Kind::Folder | Kind::System => (1, String::new()),
        Kind::File => (2, i.ext()),
        Kind::Link => (3, String::new()),
    }
}

/// Puts items in order for a sort mode. `colours` is by parsing name (Colour mode).
pub fn sort(items: &mut [Item], opts: &Options, colours: &HashMap<String, Colour>) {
    let rev = opts.reverse;
    match opts.mode {
        Mode::Alphabetical => items.sort_by(|a, b| if rev { by_name(b, a) } else { by_name(a, b) }),
        Mode::Colour => items.sort_by(|a, b| {
            let ka = colours.get(&a.parsing).copied().unwrap_or(Colour::Grey { light: 0.5 });
            let kb = colours.get(&b.parsing).copied().unwrap_or(Colour::Grey { light: 0.5 });
            let o = ka.order(&kb);
            (if rev { o.reverse() } else { o }).then_with(|| by_name(a, b))
        }),
        Mode::Type => items.sort_by(|a, b| type_rank(a).cmp(&type_rank(b)).then_with(|| if rev { by_name(b, a) } else { by_name(a, b) })),
        Mode::Date => items.sort_by(|a, b| match (a.modified, b.modified) {
            (Some(x), Some(y)) => (if rev { x.cmp(&y) } else { y.cmp(&x) }).then_with(|| by_name(a, b)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => by_name(a, b),
        }),
        Mode::Size => items.sort_by(|a, b| {
            let sized = |i: &Item| if i.kind == Kind::File { i.size } else { None };
            match (sized(a), sized(b)) {
                (Some(x), Some(y)) => (if rev { x.cmp(&y) } else { y.cmp(&x) }).then_with(|| by_name(a, b)),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => by_name(a, b),
            }
        }),
        Mode::Custom => {
            let at: HashMap<String, usize> = opts.custom.iter().enumerate().map(|(i, p)| (p.to_ascii_lowercase(), i)).collect();
            items.sort_by(|a, b| match (at.get(&a.parsing.to_ascii_lowercase()), at.get(&b.parsing.to_ascii_lowercase())) {
                (Some(x), Some(y)) => x.cmp(y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => by_name(a, b),
            })
        }
    }
}

// ---------------------------------------------------------------- planning

/// One icon that moves.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub parsing: String,
    pub name: String,
    pub from: P,
    pub to: P,
    /// None when it starts on another monitor.
    pub from_cell: Option<Cell>,
    pub to_cell: Cell,
}

/// Where everything goes.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Every item's new cell (pinned, sorted and the Recycle Bin), by parsing name.
    pub cells: Vec<(String, Cell)>,
    /// Only the icons whose position changes.
    pub moves: Vec<Move>,
    /// Didn't fit on the primary monitor's grid: left where they are.
    pub overflow: Vec<String>,
    /// Left on other monitors.
    pub left_elsewhere: usize,
    /// The layout after arranging (every icon, flags = [`Flags::ARRANGED`]).
    pub target: Snapshot,
}

/// Works out an arrangement. Nothing changes until [`Shell::place`] is given the result.
pub fn plan(desk: &Desktop, opts: &Options, colours: &HashMap<String, Colour>) -> Plan {
    let g = &desk.grid;
    let pinned: HashSet<String> = opts.pinned.iter().map(|p| p.to_ascii_lowercase()).collect();
    let mut taken: HashSet<Cell> = HashSet::new();
    let mut cells: Vec<(String, Cell)> = Vec::new();
    let mut left_elsewhere = 0;

    // The Recycle Bin first: its cell is never part of the sort.
    let mut sortable: Vec<Item> = Vec::new();
    for it in &desk.items {
        if opts.recycle_top_right && it.is_recycle_bin() {
            let c = g.top_right();
            taken.insert(c);
            cells.push((it.parsing.clone(), c));
        }
    }
    // Pinned items keep their cell (unless the Recycle Bin claimed it).
    for it in &desk.items {
        if opts.recycle_top_right && it.is_recycle_bin() {
            continue;
        }
        let here = g.cell_of(it.pos);
        if here.is_none() && !opts.bring_others {
            left_elsewhere += 1;
            continue;
        }
        match here {
            Some(c) if pinned.contains(&it.parsing.to_ascii_lowercase()) && !taken.contains(&c) => {
                taken.insert(c);
                cells.push((it.parsing.clone(), c));
            }
            _ => sortable.push(it.clone()),
        }
    }

    sort(&mut sortable, opts, colours);
    let mut free = g.order(opts.fill, opts.corner).into_iter().filter(|c| !taken.contains(c));
    let mut overflow = Vec::new();
    let mut last_group: Option<String> = None;
    for it in &sortable {
        let grp = group_of(it, opts.mode, colours);
        if opts.gaps && last_group.as_ref().is_some_and(|l| *l != grp) {
            free.next(); // one empty cell between groups
        }
        last_group = Some(grp);
        match free.next() {
            Some(c) => cells.push((it.parsing.clone(), c)),
            None => overflow.push(it.parsing.clone()),
        }
    }

    let moves = moves_for(desk, &cells);
    let mut target = Snapshot::of(desk);
    target.flags = Flags::ARRANGED;
    for (p, c) in &cells {
        target.set(p, g.pos(*c));
    }
    Plan { cells, moves, overflow, left_elsewhere, target }
}

fn moves_for(desk: &Desktop, cells: &[(String, Cell)]) -> Vec<Move> {
    let g = &desk.grid;
    cells
        .iter()
        .filter_map(|(p, c)| {
            let it = desk.find(p)?;
            let to = g.pos(*c);
            let from_cell = g.cell_of(it.pos);
            // Same cell (Windows may have nudged it a pixel or two) = not a move.
            (from_cell != Some(*c)).then(|| Move { parsing: it.parsing.clone(), name: it.name.clone(), from: it.pos, to, from_cell, to_cell: *c })
        })
        .collect()
}

// ---------------------------------------------------------------- snapshots

/// One icon's saved position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapItem {
    pub parsing: String,
    pub x: i32,
    pub y: i32,
}

/// Every icon's position plus the view flags: what Apply records as "before",
/// and what named layouts hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub flags: Flags,
    /// The grid spacing when taken (positions within half a cell count as the same).
    pub spacing: P,
    pub items: Vec<SnapItem>,
}

impl Snapshot {
    pub fn of(desk: &Desktop) -> Snapshot {
        Snapshot { flags: desk.flags, spacing: desk.grid.spacing, items: desk.items.iter().map(|i| SnapItem { parsing: i.parsing.clone(), x: i.pos.x, y: i.pos.y }).collect() }
    }

    pub fn get(&self, parsing: &str) -> Option<P> {
        self.items.iter().find(|i| i.parsing.eq_ignore_ascii_case(parsing)).map(|i| P::new(i.x, i.y))
    }

    pub fn set(&mut self, parsing: &str, p: P) {
        match self.items.iter_mut().find(|i| i.parsing.eq_ignore_ascii_case(parsing)) {
            Some(i) => {
                i.x = p.x;
                i.y = p.y;
            }
            None => self.items.push(SnapItem { parsing: parsing.to_string(), x: p.x, y: p.y }),
        }
    }

    /// One line of JSON, for the History file.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn parse(s: &str) -> Result<Snapshot> {
        serde_json::from_str(s).map_err(|e| Error::Parse { file: "desktop layout".into(), msg: e.to_string() })
    }

    /// Whether `now` already looks like `self`: same flags, and every icon both
    /// know about within half a cell of where `self` puts it.
    pub fn matches(&self, now: &Snapshot) -> bool {
        if self.flags != now.flags {
            return false;
        }
        let (hx, hy) = ((self.spacing.x / 2).max(1), (self.spacing.y / 2).max(1));
        self.items.iter().all(|i| now.get(&i.parsing).is_none_or(|p| (p.x - i.x).abs() < hx && (p.y - i.y).abs() < hy))
    }

    /// "42 icons, auto arrange on".
    pub fn describe(&self) -> String {
        format!(
            "{} icons, auto arrange {}, align to grid {}",
            self.items.len(),
            if self.flags.auto_arrange { "on" } else { "off" },
            if self.flags.snap_to_grid { "on" } else { "off" }
        )
    }
}

/// What restoring a snapshot does on today's desktop.
#[derive(Clone, Debug, PartialEq)]
pub struct Restore {
    pub moves: Vec<(String, P)>,
    pub flags: Flags,
    /// In the snapshot but not on the desktop any more.
    pub missing: usize,
    /// On the desktop but not in the snapshot: put in the next free cells.
    pub added: usize,
}

/// Puts icons back where a snapshot had them. New icons go into the next free
/// cells; the Recycle Bin goes top-right when `recycle_top_right`.
pub fn restore_plan(desk: &Desktop, snap: &Snapshot, recycle_top_right: bool) -> Restore {
    let g = &desk.grid;
    let mut moves = Vec::new();
    let mut taken: HashSet<Cell> = HashSet::new();
    let rb_cell = g.top_right();
    if recycle_top_right && desk.find(RECYCLE_BIN).is_some() {
        taken.insert(rb_cell);
    }
    let mut new_items = Vec::new();
    for it in &desk.items {
        if recycle_top_right && it.is_recycle_bin() {
            moves.push((it.parsing.clone(), g.pos(rb_cell)));
            continue;
        }
        match snap.get(&it.parsing) {
            Some(p) => {
                if let Some(c) = g.cell_of(p) {
                    taken.insert(c);
                }
                moves.push((it.parsing.clone(), p));
            }
            None => new_items.push(it),
        }
    }
    let added = new_items.len();
    let mut free = g.order(Fill::Columns, Corner::TopLeft).into_iter().filter(|c| !taken.contains(c));
    for it in new_items {
        match free.next() {
            Some(c) => moves.push((it.parsing.clone(), g.pos(c))),
            None => break,
        }
    }
    let missing = snap.items.iter().filter(|s| desk.find(&s.parsing).is_none()).count();
    Restore { moves, flags: snap.flags, missing, added }
}

/// Arranges for real: places every icon of the plan and sets [`Flags::ARRANGED`].
/// (The app and CLI go through History instead; this is what History runs.)
pub fn apply_snapshot(shell: &dyn Shell, snap: &Snapshot, recycle_top_right: bool) -> Result<Restore> {
    let desk = shell.read()?;
    let r = restore_plan(&desk, snap, recycle_top_right);
    // Auto arrange must be off while placing, or Windows moves them straight back.
    shell.place(&[], Some(Flags { auto_arrange: false, snap_to_grid: r.flags.snap_to_grid }))?;
    shell.place(&r.moves, Some(r.flags))?;
    Ok(r)
}

#[cfg(test)]
mod tests;
