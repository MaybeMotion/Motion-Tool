use std::collections::HashMap;
use std::sync::Arc;

use super::memory::MemShell;
use super::*;
use crate::history::{Action, Engine};
use crate::system::MemorySystem;

/// A 4 x 3 grid of 100 px cells, work area from (0,0), first cell at (10,5).
fn grid() -> Grid {
    Grid { work: R { left: 0, top: 0, right: 410, bottom: 305 }, spacing: P::new(100, 100), origin: P::new(10, 5) }
}

fn item(name: &str, kind: Kind, cell: (usize, usize)) -> Item {
    let g = grid();
    let parsing = match kind {
        Kind::System if name == "Recycle Bin" => RECYCLE_BIN.to_string(),
        Kind::System => format!("::{{{name}}}"),
        Kind::Folder => format!("C:\\Users\\me\\Desktop\\{name}"),
        Kind::App => format!("C:\\Users\\me\\Desktop\\{name}.lnk"),
        Kind::Link => format!("C:\\Users\\me\\Desktop\\{name}.url"),
        Kind::File => format!("C:\\Users\\me\\Desktop\\{name}"),
    };
    Item { name: name.into(), parsing, kind, modified: None, size: None, pos: g.pos(Cell { col: cell.0, row: cell.1 }) }
}

fn desk(items: Vec<Item>) -> Desktop {
    Desktop { items, grid: grid(), flags: Flags { auto_arrange: true, snap_to_grid: true }, screen: R { left: 0, top: 0, right: 410, bottom: 305 } }
}

fn opts(mode: Mode) -> Options {
    Options { mode, recycle_top_right: false, ..Options::default() }
}

fn names(items: &[Item]) -> Vec<&str> {
    items.iter().map(|i| i.name.as_str()).collect()
}

fn cell_of(plan: &Plan, name_part: &str) -> Cell {
    plan.cells.iter().find(|(p, _)| p.contains(name_part)).map(|(_, c)| *c).unwrap()
}

fn c(col: usize, row: usize) -> Cell {
    Cell { col, row }
}

#[test]
fn natural_order_ignores_case_and_lnk() {
    let mut v = vec![item("App 10", Kind::App, (0, 0)), item("app 2", Kind::App, (0, 1)), item("Zed", Kind::App, (0, 2)), item("App 1", Kind::App, (1, 0))];
    v[3].name = "App 1.lnk".into();
    sort(&mut v, &opts(Mode::Alphabetical), &HashMap::new());
    assert_eq!(names(&v), ["App 1.lnk", "app 2", "App 10", "Zed"]);
    let mut o = opts(Mode::Alphabetical);
    o.reverse = true;
    sort(&mut v, &o, &HashMap::new());
    assert_eq!(names(&v), ["Zed", "App 10", "app 2", "App 1.lnk"]);
    assert_eq!(natural_cmp("Track 9", "track 10"), std::cmp::Ordering::Less);
    assert_eq!(natural_cmp("a2", "a10"), std::cmp::Ordering::Less);
}

#[test]
fn rainbow_with_greys_last() {
    let v: Vec<Item> = ["grey", "blue", "red", "white", "green", "pink-red"].iter().enumerate().map(|(i, n)| item(n, Kind::App, (i % 4, i / 4))).collect();
    let mut colours = HashMap::new();
    let mut put = |n: &str, c: Colour| {
        colours.insert(v.iter().find(|i| i.name == n).unwrap().parsing.clone(), c);
    };
    put("grey", Colour::Grey { light: 0.5 });
    put("white", Colour::Grey { light: 0.95 });
    put("blue", Colour::Hue { hue: 220.0, sat: 0.8, light: 0.5 });
    put("red", Colour::Hue { hue: 2.0, sat: 0.8, light: 0.5 });
    put("pink-red", Colour::Hue { hue: 352.0, sat: 0.8, light: 0.5 });
    put("green", Colour::Hue { hue: 120.0, sat: 0.8, light: 0.5 });
    let mut v2 = v.clone();
    sort(&mut v2, &opts(Mode::Colour), &colours);
    assert_eq!(names(&v2), ["pink-red", "red", "green", "blue", "white", "grey"]);
}

#[test]
fn dominant_colour_ignores_greys_and_transparency() {
    // Mostly transparent and grey outline, with a blue middle.
    let mut px = Vec::new();
    for i in 0..400 {
        px.extend_from_slice(match i % 4 {
            0 => &[0, 0, 0, 0],
            1 => &[128, 128, 128, 255],
            _ => &[30, 90, 230, 255],
        });
    }
    match colour::dominant(&px) {
        Colour::Hue { hue, .. } => assert!((200.0..240.0).contains(&hue), "hue {hue}"),
        g => panic!("expected blue, got {g:?}"),
    }
    let grey: Vec<u8> = (0..100).flat_map(|_| [200u8, 200, 205, 255]).collect();
    assert!(matches!(colour::dominant(&grey), Colour::Grey { .. }));
    assert_eq!(Colour::Grey { light: 0.2 }.band(), 12);
}

#[test]
fn type_date_size_and_custom() {
    let mut v = vec![
        item("site", Kind::Link, (0, 0)),
        item("b.txt", Kind::File, (0, 1)),
        item("a.pdf", Kind::File, (0, 2)),
        item("Docs", Kind::Folder, (1, 0)),
        item("Steam", Kind::App, (1, 1)),
    ];
    sort(&mut v, &opts(Mode::Type), &HashMap::new());
    assert_eq!(names(&v), ["Steam", "Docs", "a.pdf", "b.txt", "site"]);

    for (i, it) in v.iter_mut().enumerate() {
        it.modified = (it.kind != Kind::Folder).then_some(1000 + i as i64);
        it.size = (it.kind == Kind::File).then_some(10 * (i as u64 + 1));
    }
    sort(&mut v, &opts(Mode::Date), &HashMap::new());
    assert_eq!(names(&v), ["site", "b.txt", "a.pdf", "Steam", "Docs"]); // newest first, no date last
    let mut o = opts(Mode::Size);
    sort(&mut v, &o, &HashMap::new());
    assert_eq!(&names(&v)[..2], ["b.txt", "a.pdf"]); // biggest file first
    assert_eq!(&names(&v)[2..], ["Docs", "site", "Steam"]); // then the rest A–Z
    o.reverse = true;
    sort(&mut v, &o, &HashMap::new());
    assert_eq!(&names(&v)[..2], ["a.pdf", "b.txt"]);

    let mut o = opts(Mode::Custom);
    o.custom = vec![v.iter().find(|i| i.name == "site").unwrap().parsing.to_uppercase(), v.iter().find(|i| i.name == "Docs").unwrap().parsing.clone()];
    sort(&mut v, &o, &HashMap::new());
    assert_eq!(names(&v), ["site", "Docs", "a.pdf", "b.txt", "Steam"]);
}

#[test]
fn fills_columns_or_rows_from_either_corner() {
    let d = desk(["a", "b", "c", "d"].iter().enumerate().map(|(i, n)| item(n, Kind::App, (3, i % 3))).collect::<Vec<_>>().into_iter().take(3).chain([item("d", Kind::App, (2, 2))]).collect());
    let p = plan(&d, &opts(Mode::Alphabetical), &HashMap::new());
    assert_eq!([cell_of(&p, "a."), cell_of(&p, "b."), cell_of(&p, "c."), cell_of(&p, "d.")], [c(0, 0), c(0, 1), c(0, 2), c(1, 0)]);

    let mut o = opts(Mode::Alphabetical);
    o.fill = Fill::Rows;
    let p = plan(&d, &o, &HashMap::new());
    assert_eq!([cell_of(&p, "a."), cell_of(&p, "b."), cell_of(&p, "d.")], [c(0, 0), c(1, 0), c(3, 0)]);

    o.corner = Corner::TopRight;
    let p = plan(&d, &o, &HashMap::new());
    assert_eq!([cell_of(&p, "a."), cell_of(&p, "b."), cell_of(&p, "d.")], [c(3, 0), c(2, 0), c(0, 0)]);
    o.fill = Fill::Columns;
    let p = plan(&d, &o, &HashMap::new());
    assert_eq!([cell_of(&p, "a."), cell_of(&p, "d.")], [c(3, 0), c(2, 0)]);
}

#[test]
fn pinned_cells_are_kept_and_sorting_flows_around_them() {
    let d = desk(vec![item("a", Kind::App, (2, 2)), item("b", Kind::App, (3, 0)), item("zz pinned", Kind::App, (0, 1))]);
    let mut o = opts(Mode::Alphabetical);
    o.pinned = vec![d.items[2].parsing.to_uppercase()];
    let p = plan(&d, &o, &HashMap::new());
    assert_eq!(cell_of(&p, "zz pinned"), c(0, 1));
    assert_eq!(cell_of(&p, "a."), c(0, 0));
    assert_eq!(cell_of(&p, "b."), c(0, 2)); // skipped the pinned cell
    assert!(!p.moves.iter().any(|m| m.name == "zz pinned"));
}

#[test]
fn group_gaps_leave_one_empty_cell() {
    let d = desk(vec![item("Apple", Kind::App, (3, 0)), item("Axe", Kind::App, (3, 1)), item("Bee", Kind::App, (3, 2)), item("Cat", Kind::App, (2, 0))]);
    let mut o = opts(Mode::Alphabetical);
    o.gaps = true;
    let p = plan(&d, &o, &HashMap::new());
    assert_eq!([cell_of(&p, "Apple"), cell_of(&p, "Axe"), cell_of(&p, "Bee"), cell_of(&p, "Cat")], [c(0, 0), c(0, 1), c(1, 0), c(1, 2)]);
    // By type: apps, gap, folder.
    let d = desk(vec![item("Steam", Kind::App, (3, 0)), item("Docs", Kind::Folder, (3, 1))]);
    let mut o = opts(Mode::Type);
    o.gaps = true;
    let p = plan(&d, &o, &HashMap::new());
    assert_eq!([cell_of(&p, "Steam"), cell_of(&p, "Docs")], [c(0, 0), c(0, 2)]);
}

#[test]
fn recycle_bin_always_top_right() {
    let d = desk(vec![item("Recycle Bin", Kind::System, (0, 0)), item("a", Kind::App, (3, 0)), item("b", Kind::App, (1, 1))]);
    for corner in [Corner::TopLeft, Corner::TopRight] {
        for fill in [Fill::Columns, Fill::Rows] {
            let o = Options { corner, fill, ..Options::default() };
            let p = plan(&d, &o, &HashMap::new());
            assert_eq!(cell_of(&p, RECYCLE_BIN), c(3, 0));
            let others: Vec<Cell> = p.cells.iter().filter(|(n, _)| n != RECYCLE_BIN).map(|(_, c)| *c).collect();
            assert!(!others.contains(&c(3, 0)), "{corner:?} {fill:?}");
        }
    }
    // Even when pinned somewhere else.
    let mut o = Options { pinned: vec![RECYCLE_BIN.into()], ..Options::default() };
    o.mode = Mode::Type;
    assert_eq!(cell_of(&plan(&d, &o, &HashMap::new()), RECYCLE_BIN), c(3, 0));
    // Rule off: sorted like anything else.
    let p = plan(&d, &opts(Mode::Alphabetical), &HashMap::new());
    assert_ne!(cell_of(&p, RECYCLE_BIN), c(3, 0));
}

#[test]
fn other_monitors_and_overflow() {
    let mut far = item("far", Kind::App, (0, 0));
    far.pos = P::new(-500, 40);
    let mut items = vec![far];
    for i in 0..13 {
        items.push(item(&format!("i{i:02}"), Kind::App, (i % 4, (i / 4) % 3)));
    }
    let d = desk(items);
    let p = plan(&d, &opts(Mode::Alphabetical), &HashMap::new());
    assert_eq!(p.left_elsewhere, 1);
    assert_eq!(p.overflow.len(), 1); // 13 icons, 12 cells
    assert_eq!(p.target.get(&d.items[0].parsing), Some(P::new(-500, 40)));
    let o = Options { bring_others: true, recycle_top_right: false, ..Options::default() };
    let p = plan(&d, &o, &HashMap::new());
    assert_eq!(p.left_elsewhere, 0);
    assert_eq!(cell_of(&p, "far"), c(0, 0));
}

#[test]
fn grid_lines_up_with_existing_icons() {
    let work = R { left: 0, top: 1080, right: 2560, bottom: 2465 };
    let pos: Vec<P> = (0..10).map(|i| P::new(13 + 75 * (i % 3), 1082 + 98 * i)).chain([P::new(339, 2)]).collect();
    let g = Grid::infer(work, P::new(75, 98), &pos);
    assert_eq!(g.origin, P::new(13, 1082));
    assert_eq!((g.cols(), g.rows()), (33, 14));
    assert_eq!(g.cell_of(P::new(240, 1180)), Some(c(3, 1)));
    assert_eq!(g.cell_of(P::new(339, 2)), None);
    assert_eq!(g.top_right(), c(32, 0));
}

#[test]
fn kinds_from_parsing_names() {
    assert_eq!(Kind::of(RECYCLE_BIN, false), Kind::System);
    assert_eq!(Kind::of(r"C:\Users\me\Desktop\Steam.lnk", false), Kind::App);
    assert_eq!(Kind::of(r"C:\Users\me\Desktop\CS2.url", false), Kind::Link);
    assert_eq!(Kind::of(r"C:\Users\Public\Desktop\Tools", true), Kind::Folder);
    assert_eq!(Kind::of(r"C:\Users\me\Desktop\clip.MP4", false), Kind::File);
    assert_eq!(item("clip.MP4", Kind::File, (0, 0)).ext(), "mp4");
}

#[test]
fn snapshot_round_trip() {
    let d = desk(vec![item("Recycle Bin", Kind::System, (0, 0)), item("a", Kind::App, (1, 2))]);
    let s = Snapshot::of(&d);
    let back = Snapshot::parse(&s.to_json()).unwrap();
    assert_eq!(back, s);
    assert!(back.matches(&s));
    let mut nudged = s.clone();
    nudged.set(&d.items[1].parsing, P::new(d.items[1].pos.x + 3, d.items[1].pos.y - 2));
    assert!(s.matches(&nudged), "a few pixels off is the same cell");
    nudged.set(&d.items[1].parsing, P::new(d.items[1].pos.x + 100, d.items[1].pos.y));
    assert!(!s.matches(&nudged));

    // Named layouts file.
    let dir = std::env::temp_dir().join(format!("mt-desk-{}", std::process::id()));
    let file = dir.join("desktop_layouts.toml");
    let mut l = store::Layouts::default();
    l.put("Work", s.clone());
    l.put("work ", s.clone()); // same name: replaced
    l.save_to(&file).unwrap();
    let l2 = store::Layouts::load_from(&file).unwrap();
    assert_eq!(l2.list.len(), 1);
    assert_eq!(l2.get("WORK").unwrap().snapshot, s);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn restore_skips_missing_and_places_new_icons() {
    let before = desk(vec![item("a", Kind::App, (2, 1)), item("gone", Kind::App, (3, 2)), item("Recycle Bin", Kind::System, (1, 1))]);
    let snap = Snapshot::of(&before);
    let mut now = desk(vec![item("a", Kind::App, (0, 0)), item("new", Kind::App, (1, 0)), item("Recycle Bin", Kind::System, (0, 1))]);
    now.flags = Flags::ARRANGED;
    let shell = MemShell::new(now.clone());
    let r = apply_snapshot(&shell, &snap, true).unwrap();
    assert_eq!((r.missing, r.added), (1, 1));
    assert_eq!(shell.position(&now.items[0].parsing), Some(grid().pos(c(2, 1))));
    assert_eq!(shell.position(&now.items[1].parsing), Some(grid().pos(c(0, 0)))); // first free cell
    assert_eq!(shell.position(RECYCLE_BIN), Some(grid().pos(c(3, 0)))); // the rule beats the snapshot
    assert_eq!(shell.read().unwrap().flags, before.flags);
}

#[test]
fn arrange_is_one_history_entry_and_undo_puts_everything_back() {
    let start = desk(vec![item("b", Kind::App, (0, 0)), item("a", Kind::App, (2, 2)), item("Recycle Bin", Kind::System, (0, 1))]);
    let shell = Arc::new(MemShell::new(start.clone()));
    let sys = MemorySystem::new();
    sys.set_desktop(shell.clone());
    let dir = std::env::temp_dir().join(format!("mt-desk-hist-{}", std::process::id()));
    let eng = Engine::new(&sys, dir.join("history.toml"));

    let p = plan(&start, &Options::default(), &HashMap::new());
    let act = vec![Action::DesktopLayout { snapshot: p.target.to_json() }];
    // Dry run moves nothing.
    let out = eng.apply("Arrange desktop by A–Z", "desktop", &act, true).unwrap();
    assert_eq!(out.changed, 1);
    assert_eq!(shell.read().unwrap(), start);

    let batches = *shell.batches.lock().unwrap();
    let out = eng.apply("Arrange desktop by A–Z", "desktop", &act, false).unwrap();
    let id = out.entry_id.unwrap();
    let after = shell.read().unwrap();
    assert_eq!(after.flags, Flags::ARRANGED);
    assert_eq!(shell.position(&start.items[1].parsing), Some(grid().pos(c(0, 0)))); // "a" first
    assert_eq!(shell.position(RECYCLE_BIN), Some(grid().pos(c(3, 0))));
    assert!(*shell.batches.lock().unwrap() - batches <= 2, "flags + one batch of moves");

    // Same layout again: nothing to change.
    assert_eq!(eng.apply("again", "desktop", &act, false).unwrap().entry_id, None);

    // A second arrangement, then undoing only the first is refused.
    let p2 = plan(&after, &Options { reverse: true, ..Options::default() }, &HashMap::new());
    let id2 = eng.apply("Arrange desktop by Z–A", "desktop", &[Action::DesktopLayout { snapshot: p2.target.to_json() }], false).unwrap().entry_id.unwrap();
    assert!(matches!(eng.undo(&[id], false), Err(crate::Error::Conflict(_))));

    // Undo both: every icon and the flags as they were (the Recycle Bin rule still holds).
    eng.undo(&[id, id2], false).unwrap();
    let back = shell.read().unwrap();
    assert_eq!(back.flags, start.flags);
    assert_eq!(shell.position(&start.items[0].parsing), Some(start.items[0].pos));
    assert_eq!(shell.position(&start.items[1].parsing), Some(start.items[1].pos));
    assert_eq!(shell.position(RECYCLE_BIN), Some(grid().pos(c(3, 0))));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn modes_parse_from_the_cli() {
    assert_eq!(Mode::parse("colour"), Some(Mode::Colour));
    assert_eq!(Mode::parse("COLOR"), Some(Mode::Colour));
    assert_eq!(Mode::parse("a-z"), Some(Mode::Alphabetical));
    assert_eq!(Mode::parse("date"), Some(Mode::Date));
    assert_eq!(Mode::parse("nope"), None);
}
