//! The Space Explorer views: treemap, folder tree, largest files,
//! suggestions and duplicates.

use std::path::PathBuf;

use eframe::egui::{self, epaint, pos2, vec2, Align2, Color32, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};
use motion_ui::anim;
use motion_ui::style::{mix, regular, semibold, Palette};
use motiontool_core::format;
use motiontool_core::space::treemap::{self, Rect as TRect};
use motiontool_core::space::{dupes, find, tree, Id as NodeId, Kind as FileKind, Tree, ROOT};

use super::space::{folder_color, kind_color, note, SortBy};
use crate::app::{JobKind, Route, ToolApp};
use crate::ui::toast::ToastKind;
use crate::ui::{button, button_icon, card, checkbox_at, corner, glyph, one_line, para, section, Glyph, Kind, AMBER};

// ---------------------------------------------------------------- treemap

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tile {
    File(NodeId, FileKind),
    /// A folder too small to open up.
    Folder(NodeId),
    /// A folder drawn with its name on top and its contents inside.
    Frame(NodeId),
    /// The many tiny items at the end of a folder, as one block.
    Rest(NodeId, u32),
}

impl Tile {
    fn id(&self) -> NodeId {
        match *self {
            Tile::File(i, _) | Tile::Folder(i) | Tile::Frame(i) | Tile::Rest(i, _) => i,
        }
    }
}

#[derive(Default)]
pub struct TreemapCache {
    key: Option<(NodeId, u64, (i32, i32))>,
    tiles: Vec<(Tile, Rect)>,
    kinds: Vec<(FileKind, u64, u32)>,
}

const HEADER: f32 = 18.0;
const MAX_TILES: usize = 6000;
const MAX_DEPTH: u32 = 8;

fn to_egui(r: TRect) -> Rect {
    Rect::from_min_size(pos2(r.x, r.y), vec2(r.w, r.h))
}

fn layout(t: &Tree, id: NodeId, area: Rect, depth: u32, out: &mut Vec<(Tile, Rect)>) {
    let kids: Vec<NodeId> = t.children(id).iter().copied().filter(|&c| t.node(c).alloc > 0 && !t.node(c).has(tree::GONE)).collect();
    let total: f64 = kids.iter().map(|&c| t.node(c).alloc as f64).sum();
    if total <= 0.0 || area.width() < 2.0 || area.height() < 2.0 {
        return;
    }
    // Everything past the point where tiles get smaller than ~5×5 px is one block.
    let px = area.width() as f64 * area.height() as f64 / total;
    let mut items: Vec<(Option<NodeId>, f64)> = Vec::new();
    let mut rest = 0.0;
    let mut rest_n = 0u32;
    for &c in &kids {
        let w = t.node(c).alloc as f64;
        if rest_n > 0 || w * px < 25.0 || out.len() + items.len() > MAX_TILES {
            rest += w;
            rest_n += 1;
        } else {
            items.push((Some(c), w));
        }
    }
    if rest_n > 0 {
        items.push((None, rest));
    }
    let placed = treemap::squarify(&items, TRect::new(area.left(), area.top(), area.width(), area.height()));
    for (k, r) in placed {
        let r = to_egui(r);
        let Some(c) = k else {
            out.push((Tile::Rest(id, rest_n), r));
            continue;
        };
        let n = t.node(c);
        if !n.is_dir() {
            out.push((Tile::File(c, FileKind::of(t.name(c))), r));
        } else if r.width() > 46.0 && r.height() > HEADER + 16.0 && depth < MAX_DEPTH && out.len() < MAX_TILES && !n.has(tree::LINK) {
            out.push((Tile::Frame(c), r));
            let inner = Rect::from_min_max(pos2(r.left() + 2.0, r.top() + HEADER), pos2(r.right() - 2.0, r.bottom() - 2.0));
            layout(t, c, inner, depth + 1, out);
        } else {
            out.push((Tile::Folder(c), r));
        }
    }
}

/// A rectangle with a soft top-left light and bottom-right shade (a flat "cushion").
fn cushion(mesh: &mut epaint::Mesh, r: Rect, c: Color32, a: f32) {
    let light = mix(c, Color32::WHITE, 0.16).gamma_multiply(a);
    let mid = c.gamma_multiply(a);
    let dark = mix(c, Color32::BLACK, 0.22).gamma_multiply(a);
    let i = mesh.vertices.len() as u32;
    let uv = epaint::WHITE_UV;
    mesh.vertices.push(epaint::Vertex { pos: r.left_top(), uv, color: light });
    mesh.vertices.push(epaint::Vertex { pos: r.right_top(), uv, color: mid });
    mesh.vertices.push(epaint::Vertex { pos: r.right_bottom(), uv, color: dark });
    mesh.vertices.push(epaint::Vertex { pos: r.left_bottom(), uv, color: mid });
    mesh.indices.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
}

/// Maps rect `r` (inside `from`) to where it lands when `from` is stretched onto `to`.
fn map_rect(r: Rect, from: Rect, to: Rect) -> Rect {
    let sx = to.width() / from.width().max(1.0);
    let sy = to.height() / from.height().max(1.0);
    let f = |p: Pos2| pos2(to.left() + (p.x - from.left()) * sx, to.top() + (p.y - from.top()) * sy);
    Rect::from_min_max(f(r.min), f(r.max))
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(a.min + (b.min - a.min) * t, a.max + (b.max - a.max) * t)
}

pub fn treemap(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let Some(t) = app.space.tree.as_ref() else { return };
    let focus = app.space.focus;

    // Breadcrumb.
    let crumbs = t.ancestors(focus);
    let mut go = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if button_icon(ui, &pal, Some(Glyph::Undo), "Up", Kind::Secondary, focus != ROOT).clicked() {
            go = t.parent(focus);
        }
        ui.add_space(8.0);
        for (i, &c) in crumbs.iter().enumerate() {
            if i > 0 {
                ui.label(egui::RichText::new("›").font(regular(14.0)).color(pal.faint));
            }
            let name = if c == ROOT { t.root_path.display().to_string() } else { t.name(c).to_string() };
            let last = i + 1 == crumbs.len();
            let resp = ui.add(egui::Label::new(egui::RichText::new(name).font(if last { semibold(13.5) } else { regular(13.5) }).color(if last { pal.text } else { pal.muted })).sense(Sense::click()));
            if !last && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                go = Some(c);
            }
        }
        ui.label(egui::RichText::new(format!("  {}", format::bytes(t.node(focus).alloc))).font(regular(13.0)).color(pal.faint));
    });
    ui.add_space(10.0);

    let w = ui.available_width();
    let h = (w * 0.56).clamp(320.0, 560.0);
    let (area, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let key = (focus, app.space.version, (area.width() as i32, area.height() as i32));
    let cache = &mut app.space.treemap;
    if cache.key != Some(key) {
        cache.tiles.clear();
        layout(t, focus, Rect::from_min_size(Pos2::ZERO, area.size()), 0, &mut cache.tiles);
        if cache.key.is_none_or(|k| k.0 != focus || k.1 != app.space.version) {
            cache.kinds = find::by_kind(t, focus);
        }
        cache.key = Some(key);
    }
    let local = Rect::from_min_size(Pos2::ZERO, area.size());

    // Zoom: the new layout grows out of the tile that was clicked (or shrinks back into place).
    let mut e = 1.0;
    let mut from_to = None;
    if let Some((zoom_in, tile, since)) = app.space.zoom {
        let p = anim::progress(now, since, 0.38, reduced);
        e = anim::ease_out_cubic(p);
        if p >= 1.0 {
            app.space.zoom = None;
        } else {
            ui.ctx().request_repaint();
            if zoom_in && tile.is_positive() {
                from_to = Some((local, tile)); // whole map squeezed into the old tile → full
            } else if !zoom_in {
                // Find where the folder we came from sits now, and start with it filling the map.
                if let Some(prev) = app.space.prev_focus {
                    let ancestors = t.ancestors(prev);
                    if let Some((_, r)) = cache.tiles.iter().rev().find(|(tile, _)| ancestors.contains(&tile.id())) {
                        from_to = Some((*r, local));
                    }
                }
            }
        }
    }
    let place = |r: Rect| -> Rect {
        let r = match from_to {
            Some((from, to)) if from.is_positive() => lerp_rect(map_rect(r, from, to), r, e),
            _ => r,
        };
        r.translate(area.min.to_vec2())
    };

    let painter = ui.painter_at(area);
    painter.rect_filled(area, corner(12.0), mix(pal.background, pal.text, 0.03));
    let mut mesh = epaint::Mesh::default();
    let a = if from_to.is_some() { 0.55 + 0.45 * e } else { 1.0 };
    for (tile, r) in &cache.tiles {
        let r = place(*r).shrink(0.5);
        if r.width() < 1.0 || r.height() < 1.0 {
            continue;
        }
        let c = match tile {
            Tile::File(_, k) => kind_color(*k, &pal),
            Tile::Folder(_) => folder_color(&pal),
            Tile::Frame(_) => mix(pal.background, pal.text, 0.09),
            Tile::Rest(..) => mix(pal.background, pal.text, 0.13),
        };
        cushion(&mut mesh, r, c, a);
    }
    painter.add(egui::Shape::mesh(mesh));
    // Frame names, selection outlines.
    for (tile, r) in &cache.tiles {
        let r = place(*r);
        if let Tile::Frame(id) = tile {
            if r.width() > 50.0 {
                let label = format!("{}  {}", t.name(*id), format::bytes(t.node(*id).alloc));
                let g = one_line(ui, &label, semibold(11.0), pal.text, r.width() - 10.0);
                painter.galley(pos2(r.left() + 5.0, r.top() + (HEADER - g.size().y) / 2.0), g, pal.text.gamma_multiply(a));
            }
        } else if let Tile::File(id, _) | Tile::Folder(id) = tile {
            if r.width() > 64.0 && r.height() > 30.0 {
                let g = one_line(ui, t.name(*id), regular(11.0), Color32::WHITE, r.width() - 10.0);
                painter.galley(pos2(r.left() + 5.0, r.top() + 4.0), g, Color32::WHITE.gamma_multiply(0.92 * a));
                if r.height() > 46.0 {
                    painter.text(pos2(r.left() + 5.0, r.top() + 19.0), Align2::LEFT_TOP, format::bytes(t.node(*id).alloc), regular(10.5), Color32::WHITE.gamma_multiply(0.7 * a));
                }
            }
        }
        if app.space.selected.contains(&tile.id()) && !matches!(tile, Tile::Rest(..)) {
            painter.rect_stroke(r.shrink(1.0), corner(2.0), Stroke::new(2.5, pal.accent), StrokeKind::Inside);
        }
    }

    // Hover: the deepest tile under the pointer.
    let mut hovered = None;
    if let Some(pos) = resp.hover_pos() {
        let lp = pos - area.min.to_vec2();
        if let Some((tile, r)) = cache.tiles.iter().rev().find(|(_, r)| r.contains(lp)) {
            hovered = Some((*tile, r.translate(area.min.to_vec2())));
        }
    }
    if let Some((tile, r)) = hovered {
        let soft = ui.ctx().animate_bool_with_time(Id::unique(("tm-hover", tile.id(), matches!(tile, Tile::Rest(..)))), true, 0.12);
        painter.rect_stroke(r.shrink(0.5), corner(2.0), Stroke::new(1.5, Color32::WHITE.gamma_multiply(0.85 * soft)), StrokeKind::Inside);
        let id = tile.id();
        let node = *t.node(id);
        let parent_size = t.parent(id).map(|p| t.node(p).alloc).unwrap_or(node.alloc).max(1);
        let (title, detail) = match tile {
            Tile::Rest(parent, n) => (format!("{} smaller items", n), format!("in {}", t.path(parent).display())),
            _ => (
                t.name(id).to_string(),
                format!(
                    "{} on disk · {:.1}% of its folder{}{}\n{}",
                    format::bytes(node.alloc),
                    node.alloc as f64 * 100.0 / parent_size as f64,
                    if node.is_dir() { format!(" · {}", format::count(node.files as usize, "file", "files")) } else { format!(" · {}", FileKind::of(t.name(id)).label()) },
                    if node.modified > 0 { format!(" · modified {}", date(node.modified)) } else { String::new() },
                    t.path(id).display()
                ),
            ),
        };
        resp.clone().on_hover_ui_at_pointer(|ui| {
            ui.label(egui::RichText::new(title).font(semibold(13.0)).color(pal.text));
            ui.label(egui::RichText::new(detail).font(regular(12.0)).color(pal.muted));
            ui.label(egui::RichText::new(if matches!(tile, Tile::File(..)) { "Click to select" } else { "Click to open · right-click to select" }).font(regular(11.0)).color(pal.faint));
        });
    }
    let mut zoom_to = None;
    if let Some((tile, r)) = hovered {
        if resp.clicked() {
            match tile {
                Tile::File(id, _) => app.space.toggle(id),
                Tile::Folder(id) | Tile::Frame(id) => zoom_to = Some((id, r.translate(-area.min.to_vec2()))),
                Tile::Rest(parent, _) => {
                    if parent != focus {
                        zoom_to = Some((parent, r.translate(-area.min.to_vec2())));
                    }
                }
            }
        } else if resp.secondary_clicked() && !matches!(tile, Tile::Rest(..)) {
            app.space.toggle(tile.id());
        }
    }
    if let Some((id, r)) = zoom_to {
        app.set_focus(id, Some(r), now);
    } else if let Some(id) = go {
        app.set_focus(id, None, now);
    }

    // Legend: what the colours mean (only kinds present here).
    ui.add_space(10.0);
    let kinds = app.space.treemap.kinds.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(14.0, 6.0);
        for (k, bytes, _) in kinds.iter().take(10) {
            let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
            ui.painter().rect_filled(r, corner(3.0), kind_color(*k, &pal));
            ui.add_space(-8.0);
            ui.label(egui::RichText::new(format!("{} {}", k.label(), format::bytes(*bytes))).font(regular(12.0)).color(pal.muted));
        }
        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
        ui.painter().rect_filled(r, corner(3.0), folder_color(&pal));
        ui.add_space(-8.0);
        ui.label(egui::RichText::new("Folder too small to open").font(regular(12.0)).color(pal.muted));
    });
}

pub fn date(unix: u32) -> String {
    chrono::DateTime::from_timestamp(unix as i64, 0).map(|d| d.with_timezone(&chrono::Local).format("%d %b %Y").to_string()).unwrap_or_default()
}

// ---------------------------------------------------------------- folder tree

const ROW: f32 = 32.0;
const SHOW_CHILDREN: usize = 200;

pub fn folders(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    // Sort header.
    let w = ui.available_width();
    let cols = Cols::new(w);
    let (head, _) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
    let mut sort = app.space.sort;
    for (label, x, align, s) in [
        ("Name", head.left() + cols.name, Align2::LEFT_CENTER, SortBy::Name),
        ("Size on disk", head.left() + cols.size + cols.size_w, Align2::RIGHT_CENTER, SortBy::Size),
        ("Files", head.left() + cols.files + cols.files_w, Align2::RIGHT_CENTER, SortBy::Files),
        ("Modified", head.left() + cols.date + cols.date_w, Align2::RIGHT_CENTER, SortBy::Modified),
    ] {
        let on = sort == s;
        let text = if on { format!("{label} ↓") } else { label.to_string() };
        let r = ui.painter().text(pos2(x, head.center().y), align, text, semibold(11.5), if on { pal.text } else { pal.faint });
        if ui.interact(r.expand(4.0), Id::unique(("sort", label)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            sort = s;
        }
    }
    app.space.sort = sort;
    ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, pal.border));
    ui.add_space(4.0);

    let Some(t) = app.space.tree.as_ref() else { return };
    let mut rows = Vec::new();
    build_rows(t, ROOT, 0, &app.space.expanded, sort, &mut rows);
    let mut toggles = Vec::new();
    let mut expand = Vec::new();
    let mut opens = Vec::new();
    for row in rows {
        let (id, depth) = match row {
            Row::More(depth, extra, bytes) => {
                let (r, _) = ui.allocate_exact_size(vec2(w, ROW), Sense::hover());
                ui.painter().text(pos2(r.left() + cols.name + depth as f32 * 18.0 + 18.0, r.center().y), Align2::LEFT_CENTER, format!("… and {extra} smaller items ({})", format::bytes(bytes)), regular(12.5), pal.faint);
                continue;
            }
            Row::Node(id, depth) => (id, depth),
        };
        let n = *t.node(id);
        let (r, resp) = ui.allocate_exact_size(vec2(w, ROW), Sense::click());
        let hover = ui.ctx().animate_bool_with_time(Id::unique(("row", id)), resp.hovered(), 0.12);
        let sel = app.space.selected.contains(&id);
        let p = ui.painter();
        if hover > 0.0 || sel {
            p.rect_filled(r, corner(8.0), mix(pal.text.gamma_multiply(0.045 * hover), pal.accent.gamma_multiply(0.12), if sel { 1.0 } else { 0.0 }));
        }
        if id != ROOT {
            let cb = Rect::from_center_size(pos2(r.left() + 14.0, r.center().y), vec2(16.0, 16.0));
            if checkbox_at(ui, &pal, cb, Id::unique(("fcb", id)), sel, reduced) {
                toggles.push(id);
            }
        }
        let x = r.left() + cols.name + depth as f32 * 18.0;
        let p = ui.painter();
        if n.is_dir() && !n.has(tree::LINK) {
            let open = app.space.expanded.contains(&id);
            let rot = ui.ctx().animate_bool_with_time(Id::unique(("chev", id)), open, if reduced { 0.0 } else { 0.18 });
            chevron(p, pos2(x + 6.0, r.center().y), rot, pal.muted);
        } else {
            let col = if n.is_dir() { folder_color(&pal) } else { kind_color(FileKind::of(t.name(id)), &pal) };
            p.circle_filled(pos2(x + 6.0, r.center().y), 3.5, col);
        }
        let name = if id == ROOT { t.root_path.display().to_string() } else { t.name(id).to_string() };
        let name_w = cols.bar - (x - r.left()) - 26.0;
        let col = if n.has(tree::GONE) { pal.faint } else { pal.text };
        let g = one_line(ui, &name, if n.is_dir() { semibold(13.0) } else { regular(13.0) }, col, name_w);
        let p = ui.painter();
        p.galley(pos2(x + 18.0, r.center().y - g.size().y / 2.0), g, col);
        // Share of the parent folder.
        let parent = t.parent(id).map(|pid| t.node(pid).alloc).unwrap_or(n.alloc).max(1);
        let frac = n.alloc as f32 / parent as f32;
        let bar = Rect::from_min_size(pos2(r.left() + cols.bar, r.center().y - 3.0), vec2(cols.bar_w, 6.0));
        p.rect_filled(bar, corner(3.0), pal.text.gamma_multiply(0.07));
        p.rect_filled(Rect::from_min_size(bar.min, vec2(cols.bar_w * frac, 6.0)), corner(3.0), mix(pal.accent, pal.surface, 0.15));
        p.text(pos2(r.left() + cols.size + cols.size_w, r.center().y), Align2::RIGHT_CENTER, format::bytes(n.alloc), semibold(12.5), pal.text);
        if n.is_dir() {
            p.text(pos2(r.left() + cols.files + cols.files_w, r.center().y), Align2::RIGHT_CENTER, format::thousands(n.files as u64), regular(12.5), pal.muted);
        }
        if n.modified > 0 {
            p.text(pos2(r.left() + cols.date + cols.date_w, r.center().y), Align2::RIGHT_CENTER, date(n.modified), regular(12.5), pal.muted);
        }
        if resp.clicked() {
            if n.is_dir() && !n.has(tree::LINK) {
                expand.push(id);
            } else {
                toggles.push(id);
            }
        }
        if resp.double_clicked() && !n.is_dir() {
            opens.push(id);
        }
    }
    for id in toggles {
        app.space.toggle(id);
    }
    for id in expand {
        if !app.space.expanded.remove(&id) {
            app.space.expanded.insert(id);
        }
    }
    if let Some(&id) = opens.first() {
        if let Some(t) = app.space.tree.as_ref() {
            if let Err(e) = motiontool_core::space::actions::open_in_explorer(&t.path(id)) {
                app.toasts.push(ToastKind::Error, &e.to_string(), now);
            }
        }
    }
}

enum Row {
    Node(NodeId, u32),
    /// "… and N smaller items": (depth, count, bytes)
    More(u32, usize, u64),
}

fn build_rows(t: &Tree, id: NodeId, depth: u32, expanded: &std::collections::HashSet<NodeId>, sort: SortBy, out: &mut Vec<Row>) {
    out.push(Row::Node(id, depth));
    if out.len() > 4000 || !t.node(id).is_dir() || !expanded.contains(&id) {
        return;
    }
    let kids = sorted(t, id, sort);
    for &c in kids.iter().take(SHOW_CHILDREN) {
        build_rows(t, c, depth + 1, expanded, sort, out);
    }
    if kids.len() > SHOW_CHILDREN {
        let bytes = kids[SHOW_CHILDREN..].iter().map(|&c| t.node(c).alloc).sum();
        out.push(Row::More(depth + 1, kids.len() - SHOW_CHILDREN, bytes));
    }
}

fn sorted(t: &Tree, id: NodeId, by: SortBy) -> Vec<NodeId> {
    let mut v: Vec<NodeId> = t.children(id).iter().copied().filter(|&c| !t.node(c).has(tree::GONE)).collect();
    match by {
        SortBy::Size => {}
        SortBy::Files => v.sort_by_key(|&c| std::cmp::Reverse(t.node(c).files)),
        SortBy::Modified => v.sort_by_key(|&c| std::cmp::Reverse(t.node(c).modified)),
        SortBy::Name => v.sort_by_key(|&c| (!t.node(c).is_dir(), t.name(c).to_lowercase())),
    }
    v
}

fn chevron(p: &egui::Painter, c: Pos2, open: f32, color: Color32) {
    // ">" turning to "v" as it opens.
    let a = open * std::f32::consts::FRAC_PI_2;
    let rot = |v: egui::Vec2| c + vec2(v.x * a.cos() - v.y * a.sin(), v.x * a.sin() + v.y * a.cos());
    p.line(vec![rot(vec2(-2.0, -4.0)), rot(vec2(2.5, 0.0)), rot(vec2(-2.0, 4.0))], Stroke::new(1.6, color));
}

struct Cols {
    name: f32,
    bar: f32,
    bar_w: f32,
    size: f32,
    size_w: f32,
    files: f32,
    files_w: f32,
    date: f32,
    date_w: f32,
}

impl Cols {
    fn new(w: f32) -> Cols {
        let date_w = 96.0;
        let files_w = 80.0;
        let size_w = 90.0;
        let bar_w = (w * 0.12).clamp(60.0, 140.0);
        let date = w - date_w - 8.0;
        let files = date - files_w - 8.0;
        let size = files - size_w - 8.0;
        let bar = size - bar_w - 16.0;
        Cols { name: 32.0, bar, bar_w, size, size_w, files, files_w, date, date_w }
    }
}

// ---------------------------------------------------------------- largest files

const SIZES: [(&str, u64); 4] = [("Any size", 0), ("Over 100 MB", 100 << 20), ("Over 1 GB", 1 << 30), ("Over 10 GB", 10 << 30)];
const AGES: [(&str, Option<u32>); 4] = [("Any age", None), ("Not changed in 6 months", Some(182)), ("In a year", Some(365)), ("In 2 years", Some(730))];

pub fn files(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    // Filters.
    let mut f = app.space.filter.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let all = f.kinds.is_empty();
        if chip(ui, &pal, "All types", None, all) {
            f.kinds.clear();
        }
        for k in FileKind::ALL {
            let on = f.kinds.contains(&k);
            if chip(ui, &pal, k.label(), Some(kind_color(k, &pal)), on) {
                if on {
                    f.kinds.retain(|x| *x != k);
                } else {
                    f.kinds.push(k);
                }
            }
        }
    });
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (label, min) in SIZES {
            if chip(ui, &pal, label, None, f.min_size == min) {
                f.min_size = min;
            }
        }
        ui.add_space(10.0);
        for (label, age) in AGES {
            if chip(ui, &pal, label, None, f.older_than_days == age) {
                f.older_than_days = age;
            }
        }
        ui.add_space(10.0);
        ui.add(egui::TextEdit::singleline(&mut f.text).hint_text("Name contains…").desired_width(180.0).margin(vec2(8.0, 6.0)));
    });
    app.space.filter = f.clone();
    let Some(t) = app.space.tree.as_ref() else { return };
    let version = app.space.version;
    let fresh = matches!(&app.space.files, Some((v, ff, _)) if *v == version && *ff == f);
    if !fresh {
        let list = find::largest(t, ROOT, &f, 100, now_unix());
        app.space.files = Some((version, f.clone(), list));
    }
    let list = app.space.files.as_ref().map(|(_, _, l)| l.clone()).unwrap_or_default();
    let total: u64 = list.iter().map(|&i| t.node(i).size).sum();
    section(ui, &pal, &format!("Top {} · {}", list.len(), format::bytes(total)));
    if list.is_empty() {
        para(ui, "No files match these filters.", 13.5, pal.muted);
        return;
    }
    let all_on = list.iter().all(|i| app.space.selected.contains(i));
    if button(ui, &pal, if all_on { "Unselect these" } else { "Select all shown" }, Kind::Ghost, true).clicked() {
        for &i in &list {
            if all_on {
                app.space.selected.remove(&i);
            } else {
                app.space.selected.insert(i);
            }
        }
    }
    ui.add_space(6.0);
    let mut toggles = Vec::new();
    let mut show = None;
    let w = ui.available_width();
    for &id in &list {
        let n = *t.node(id);
        let (r, resp) = ui.allocate_exact_size(vec2(w, 46.0), Sense::click());
        let hover = ui.ctx().animate_bool_with_time(Id::unique(("frow", id)), resp.hovered(), 0.12);
        let sel = app.space.selected.contains(&id);
        let p = ui.painter();
        p.rect_filled(r, corner(10.0), mix(pal.text.gamma_multiply(0.03 + 0.03 * hover), pal.accent.gamma_multiply(0.12), if sel { 1.0 } else { 0.0 }));
        let cb = Rect::from_center_size(pos2(r.left() + 18.0, r.center().y), vec2(16.0, 16.0));
        if checkbox_at(ui, &pal, cb, Id::unique(("filecb", id)), sel, reduced) {
            toggles.push(id);
        }
        let k = FileKind::of(t.name(id));
        let p = ui.painter();
        p.rect_filled(Rect::from_center_size(pos2(r.left() + 44.0, r.center().y), vec2(10.0, 10.0)), corner(3.0), kind_color(k, &pal));
        let text_w = w - 300.0;
        let g = one_line(ui, t.name(id), semibold(13.0), pal.text, text_w);
        let p = ui.painter();
        p.galley(pos2(r.left() + 60.0, r.top() + 6.0), g, pal.text);
        let parent = t.parent(id).map(|pp| t.path(pp).display().to_string()).unwrap_or_default();
        let g = one_line(ui, &parent, regular(11.5), pal.faint, text_w);
        let p = ui.painter();
        p.galley(pos2(r.left() + 60.0, r.top() + 25.0), g, pal.faint);
        p.text(pos2(r.right() - 150.0, r.center().y), Align2::RIGHT_CENTER, format::bytes(n.size), semibold(13.5), pal.text);
        p.text(pos2(r.right() - 140.0, r.center().y), Align2::LEFT_CENTER, if n.modified > 0 { date(n.modified) } else { String::new() }, regular(12.0), pal.muted);
        let open_r = Rect::from_center_size(pos2(r.right() - 20.0, r.center().y), vec2(28.0, 28.0));
        let or = ui.interact(open_r, Id::unique(("fopen", id)), Sense::click()).on_hover_text("Show in File Explorer").on_hover_cursor(egui::CursorIcon::PointingHand);
        glyph(ui.painter(), Glyph::Folder, open_r.center(), 13.0, mix(pal.faint, pal.text, if or.hovered() { 1.0 } else { hover }));
        if or.clicked() {
            show = Some(id);
        } else if resp.clicked() {
            toggles.push(id);
        }
        ui.add_space(4.0);
    }
    for id in toggles {
        app.space.toggle(id);
    }
    if let Some(id) = show {
        if let Some(t) = app.space.tree.as_ref() {
            if let Err(e) = motiontool_core::space::actions::open_in_explorer(&t.path(id)) {
                app.toasts.push(ToastKind::Error, &e.to_string(), now);
            }
        }
    }
}

fn now_unix() -> u32 {
    chrono::Utc::now().timestamp().max(0) as u32
}

/// A small toggle chip. Returns true when clicked.
fn chip(ui: &mut Ui, pal: &Palette, label: &str, dot: Option<Color32>, on: bool) -> bool {
    let font = regular(12.5);
    let tw = crate::ui::text_width(ui, label, font.clone());
    let dw = if dot.is_some() { 14.0 } else { 0.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(tw + dw + 22.0, 28.0), Sense::click());
    let t = ui.ctx().animate_bool_with_time(resp.id.with("on"), on, 0.18);
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.12);
    let p = ui.painter();
    p.rect_filled(r, corner(14.0), mix(pal.text.gamma_multiply(0.05 + 0.04 * hover), pal.accent.gamma_multiply(0.22), t));
    p.rect_stroke(r, corner(14.0), Stroke::new(1.0, mix(pal.border, pal.accent, t)), StrokeKind::Inside);
    if let Some(c) = dot {
        p.circle_filled(pos2(r.left() + 15.0, r.center().y), 4.0, c);
    }
    p.text(pos2(r.left() + 11.0 + dw, r.center().y), Align2::LEFT_CENTER, label, font, mix(pal.muted, pal.text, t.max(hover)));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

// ---------------------------------------------------------------- suggestions

pub fn suggestions(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let Some(t) = app.space.tree.as_ref() else { return };
    let version = app.space.version;
    if !matches!(&app.space.suggestions, Some((v, _)) if *v == version) {
        app.space.suggestions = Some((version, find::suggestions(t, &find::Places::system(), now_unix())));
    }
    let list = app.space.suggestions.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
    if list.is_empty() {
        card(ui, &pal, |ui| para(ui, "Nothing stands out: no old installers, disk images, huge videos or stale build folders found here.", 14.0, pal.muted));
        return;
    }
    para(ui, "Things that are often safe to clear, found in this scan. Nothing is selected for you: review each one.", 13.0, pal.muted);
    ui.add_space(10.0);
    let mut toggles = Vec::new();
    let mut select_all = None;
    let mut open = None;
    let mut setting = None;
    for s in &list {
        let live: Vec<NodeId> = s.items.iter().copied().filter(|&i| !t.node(i).has(tree::GONE)).collect();
        let bytes: u64 = live.iter().map(|&i| t.node(i).alloc.max(if s.advice == find::Advice::Review { 0 } else { t.node(i).size })).sum();
        let expanded = app.space.open_suggestion == Some(s.id);
        card(ui, &pal, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 260.0);
                    ui.label(egui::RichText::new(&s.title).font(semibold(15.0)).color(pal.text));
                    ui.add_space(2.0);
                    para(ui, &s.why, 12.5, pal.muted);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    match &s.advice {
                        find::Advice::Review => {
                            if !live.is_empty() {
                                let all = live.iter().all(|i| app.space.selected.contains(i));
                                if button(ui, &pal, if all { "Unselect" } else { "Select all" }, Kind::Secondary, true).clicked() {
                                    select_all = Some((live.clone(), !all));
                                }
                                if button(ui, &pal, if expanded { "Hide" } else { "Review" }, Kind::Ghost, true).clicked() {
                                    open = Some(if expanded { None } else { Some(s.id) });
                                }
                            }
                        }
                        find::Advice::Setting { label, tweak, command } => {
                            if button(ui, &pal, label, Kind::Secondary, true).clicked() {
                                setting = Some((*tweak, *command));
                            }
                        }
                    }
                    ui.label(egui::RichText::new(format::bytes(bytes)).font(semibold(17.0)).color(pal.text));
                });
            });
            if expanded {
                ui.add_space(10.0);
                for &id in live.iter().take(200) {
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    let sel = app.space.selected.contains(&id);
                    let cb = Rect::from_center_size(pos2(r.left() + 10.0, r.center().y), vec2(16.0, 16.0));
                    if checkbox_at(ui, &pal, cb, Id::unique(("scb", id)), sel, reduced) || resp.clicked() {
                        toggles.push(id);
                    }
                    let g = one_line(ui, &t.path(id).display().to_string(), regular(12.5), pal.text, r.width() - 200.0);
                    let p = ui.painter();
                    p.galley(pos2(r.left() + 28.0, r.center().y - g.size().y / 2.0), g, pal.text);
                    let n = t.node(id);
                    p.text(pos2(r.right() - 100.0, r.center().y), Align2::RIGHT_CENTER, format::bytes(n.alloc), semibold(12.5), pal.text);
                    if n.modified > 0 {
                        p.text(pos2(r.right(), r.center().y), Align2::RIGHT_CENTER, date(n.modified), regular(12.0), pal.muted);
                    }
                }
            }
        });
        ui.add_space(10.0);
    }
    for id in toggles {
        app.space.toggle(id);
    }
    if let Some((ids, on)) = select_all {
        for i in ids {
            if on {
                app.space.selected.insert(i);
            } else {
                app.space.selected.remove(&i);
            }
        }
    }
    if let Some(o) = open {
        app.space.open_suggestion = o;
    }
    if let Some((tweak, command)) = setting {
        if let Some(id) = tweak {
            app.optimise.section = crate::pages::optimise::Section::Tweaks;
            if let Some(tw) = app.optimise.catalogue.get(id) {
                app.optimise.group = tw.group;
                app.optimise.search = tw.name.clone();
                app.optimise.expanded.insert(tw.id.clone());
            }
            app.go(Route::Optimise, now);
        } else if let Some(cmd) = command {
            if let Err(e) = std::process::Command::new(cmd).spawn() {
                app.toasts.push(ToastKind::Error, &format!("Couldn't open {cmd}: {e}"), now);
            }
        }
    }
}

// ---------------------------------------------------------------- duplicates

const KEEPS: [&str; 4] = ["Keep the newest", "Keep the oldest", "Keep the shortest path", "Keep the copy in a folder…"];

pub fn duplicates(app: &mut ToolApp, ui: &mut Ui, now: f64) {
    let pal = app.look.pal.clone();
    let reduced = app.reduced();
    let Some(t) = app.space.tree.as_ref() else { return };
    if app.space.dupe_min_mb == 0 {
        app.space.dupe_min_mb = 1;
    }
    let focus = app.space.focus;
    let scope = if focus == ROOT { t.root_path.display().to_string() } else { t.path(focus).display().to_string() };
    let busy = app.busy(JobKind::SpaceDupes);
    card(ui, &pal, |ui| {
        para(ui, &format!("Finds files with exactly the same contents in {scope} (the folder open in the treemap). Files are compared by size, then their first and last 64 KB, then a full BLAKE3 hash, so only true copies are listed. Cloud-only files are never downloaded to compare."), 12.5, pal.muted);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Files over").font(regular(13.0)).color(pal.muted));
            for mb in [1u64, 10, 100, 1024] {
                let label = if mb >= 1024 { "1 GB".to_string() } else { format!("{mb} MB") };
                if chip(ui, &pal, &label, None, app.space.dupe_min_mb == mb) {
                    app.space.dupe_min_mb = mb;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if busy {
                    if button(ui, &pal, "Cancel", Kind::Ghost, true).clicked() {
                        if let Some(j) = app.jobs.iter().find(|j| j.kind == JobKind::SpaceDupes) {
                            j.task.cancel();
                        }
                    }
                } else if button_icon(ui, &pal, Some(Glyph::Flask), "Find duplicates", Kind::Primary, true).clicked() {
                    app.start_dupes(focus);
                }
            });
        });
        if let Some(j) = app.jobs.iter().find(|j| j.kind == JobKind::SpaceDupes) {
            ui.add_space(10.0);
            let w = ui.available_width();
            let (bar, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
            let f = ui.ctx().animate_value_with_time(Id::unique("dupe-frac"), j.task.fraction.unwrap_or(0.0), 0.3);
            ui.painter().rect_filled(bar, corner(3.0), pal.text.gamma_multiply(0.08));
            ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(w * f, 6.0)), corner(3.0), pal.accent);
            ui.add_space(6.0);
            para(ui, &j.task.label, 12.0, pal.muted);
        }
    });
    let Some((under, groups)) = app.space.dupes.clone() else { return };
    let Some(t) = app.space.tree.as_ref() else { return };
    let live: Vec<(usize, Vec<NodeId>)> = groups.iter().enumerate().map(|(i, g)| (i, dupes::live(t, g))).filter(|(_, v)| v.len() > 1).collect();
    let wasted: u64 = live.iter().map(|(i, v)| groups[*i].size * (v.len() as u64 - 1)).sum();
    section(ui, &pal, &format!("{} groups in {} · {} could be freed", live.len(), if under == ROOT { t.root_path.display().to_string() } else { t.name(under).to_string() }, format::bytes(wasted)));
    if live.is_empty() {
        para(ui, "No duplicates found.", 13.5, pal.muted);
        return;
    }
    // Keep-one rule: select every copy but the kept one.
    let mut pick = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (i, label) in KEEPS.iter().enumerate() {
            if chip(ui, &pal, label, None, app.space.keep == i) {
                app.space.keep = i;
            }
        }
        if app.space.keep == 3 {
            ui.add(egui::TextEdit::singleline(&mut app.space.keep_folder).hint_text("D:\\Photos").desired_width(200.0).margin(vec2(8.0, 6.0)));
        }
        if button(ui, &pal, "Select the extra copies", Kind::Secondary, true).clicked() {
            pick = true;
        }
    });
    let rule = match app.space.keep {
        0 => dupes::Keep::Newest,
        1 => dupes::Keep::Oldest,
        2 => dupes::Keep::ShortestPath,
        _ => dupes::Keep::InFolder(PathBuf::from(app.space.keep_folder.trim())),
    };
    ui.add_space(10.0);
    let mut toggles = Vec::new();
    let mut picked = Vec::new();
    for (i, files) in live.iter().take(300) {
        let g = dupes::Group { size: groups[*i].size, hash: groups[*i].hash, files: files.clone() };
        let keep = dupes::keeper(t, &g, &rule);
        if pick {
            picked.extend(files.iter().copied().filter(|&f| f != keep));
        }
        card(ui, &pal, |ui| {
            ui.label(egui::RichText::new(format!("{} copies × {}  ·  {} extra", files.len(), format::bytes(g.size), format::bytes(g.wasted()))).font(semibold(13.5)).color(pal.text));
            ui.add_space(6.0);
            for &id in files {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                let sel = app.space.selected.contains(&id);
                let cb = Rect::from_center_size(pos2(r.left() + 10.0, r.center().y), vec2(16.0, 16.0));
                if checkbox_at(ui, &pal, cb, Id::unique(("dcb", id)), sel, reduced) || resp.clicked() {
                    toggles.push(id);
                }
                let g = one_line(ui, &t.path(id).display().to_string(), regular(12.5), pal.text, r.width() - 200.0);
                let p = ui.painter();
                p.galley(pos2(r.left() + 28.0, r.center().y - g.size().y / 2.0), g, pal.text);
                if id == keep {
                    crate::ui::pill(ui, p, pos2(r.right() - 190.0, r.center().y), "Kept", pal.success, &pal);
                }
                let n = t.node(id);
                if n.modified > 0 {
                    p.text(pos2(r.right(), r.center().y), Align2::RIGHT_CENTER, date(n.modified), regular(12.0), pal.muted);
                }
            }
        });
        ui.add_space(8.0);
    }
    if live.len() > 300 {
        note(ui, &pal, &format!("Showing the 300 groups that waste the most; {} more.", live.len() - 300));
    }
    for id in toggles {
        app.space.toggle(id);
    }
    if pick {
        let n = picked.len();
        for id in picked {
            app.space.selected.insert(id);
        }
        app.toasts.push(ToastKind::Info, &format!("Selected {}: review them, then Recycle", format::count(n, "extra copy", "extra copies")), now);
    }
    let _ = AMBER;
}
