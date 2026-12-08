//! The scanned drive as a compact tree: one flat array of nodes, names in one
//! string arena, children as index ranges sorted largest first. A full system
//! drive (1–2 million entries) fits in roughly 60–80 MB.

use std::path::{Path, PathBuf};

pub const DIR: u8 = 1;
/// A junction or symbolic link: shown, never followed or counted.
pub const LINK: u8 = 2;
/// Hidden or system attribute.
pub const SYSTEM: u8 = 4;
/// A cloud placeholder (OneDrive files-on-demand): reading it would download it.
pub const CLOUD: u8 = 8;
/// Another name for a file already counted (hard link).
pub const HARDLINK: u8 = 16;
/// Removed since the scan (recycled, deleted or moved).
pub const GONE: u8 = 32;

#[derive(Clone, Copy, Debug, Default)]
pub struct Node {
    name_off: u32,
    name_len: u16,
    pub flags: u8,
    pub parent: u32,
    /// Bytes of data (for a folder: everything below it).
    pub size: u64,
    /// Bytes it takes on the drive (compressed, sparse and cloud files take less).
    pub alloc: u64,
    /// Last modified, Unix seconds (for a folder: the newest file below it).
    pub modified: u32,
    /// Files below a folder (1 for a file).
    pub files: u32,
    first_child: u32,
    child_count: u32,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.flags & DIR != 0
    }
    pub fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

pub type Id = u32;
pub const ROOT: Id = 0;

/// How the tree was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Straight from the NTFS Master File Table (admin, whole drive, seconds).
    Mft,
    /// Walking folders in parallel (no admin needed).
    Walk,
}

#[derive(Clone, Debug)]
pub struct Tree {
    /// What was scanned, e.g. `C:\` or `D:\Games`.
    pub root_path: PathBuf,
    pub method: Method,
    pub nodes: Vec<Node>,
    names: String,
    /// Children, grouped per parent (see `Node::first_child`).
    children: Vec<Id>,
    pub scan_ms: u64,
    /// Folders that couldn't be read (no access).
    pub unreadable: u32,
    pub notes: Vec<String>,
}

/// Builds a tree: add nodes in any order (a parent before its children), then `finish`.
pub struct Builder {
    tree: Tree,
}

impl Builder {
    pub fn new(root_path: &Path, method: Method) -> Builder {
        let mut b = Builder {
            tree: Tree {
                root_path: root_path.to_path_buf(),
                method,
                nodes: Vec::with_capacity(1 << 16),
                names: String::with_capacity(1 << 20),
                children: Vec::new(),
                scan_ms: 0,
                unreadable: 0,
                notes: Vec::new(),
            },
        };
        let label = root_path
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_string();
        b.add(u32::MAX, &label, DIR, 0, 0, 0);
        b
    }

    /// Adds a node; returns its id. `parent` is an id returned earlier (u32::MAX only for the root).
    pub fn add(
        &mut self,
        parent: Id,
        name: &str,
        flags: u8,
        size: u64,
        alloc: u64,
        modified: u32,
    ) -> Id {
        let t = &mut self.tree;
        let id = t.nodes.len() as Id;
        let name = if name.len() > u16::MAX as usize {
            &name[..name.floor_char_boundary(u16::MAX as usize)]
        } else {
            name
        };
        let name_off = t.names.len() as u32;
        t.names.push_str(name);
        let files = if flags & DIR == 0 && flags & HARDLINK == 0 {
            1
        } else {
            0
        };
        t.nodes.push(Node {
            name_off,
            name_len: name.len() as u16,
            flags,
            parent,
            size,
            alloc,
            modified,
            files,
            first_child: 0,
            child_count: 0,
        });
        id
    }

    /// Like `add`, at an id handed out ahead of time (parallel scans). Gaps stay
    /// empty orphans and are dropped by `finish`.
    #[allow(clippy::too_many_arguments)]
    pub fn put(
        &mut self,
        id: Id,
        parent: Id,
        name: &str,
        flags: u8,
        size: u64,
        alloc: u64,
        modified: u32,
    ) {
        let i = id as usize;
        let t = &mut self.tree;
        if t.nodes.len() <= i {
            t.nodes.resize(
                i + 1,
                Node {
                    parent: u32::MAX,
                    ..Node::default()
                },
            );
        }
        let name = if name.len() > u16::MAX as usize {
            &name[..name.floor_char_boundary(u16::MAX as usize)]
        } else {
            name
        };
        let name_off = t.names.len() as u32;
        t.names.push_str(name);
        let files = if flags & DIR == 0 && flags & HARDLINK == 0 {
            1
        } else {
            0
        };
        t.nodes[i] = Node {
            name_off,
            name_len: name.len() as u16,
            flags,
            parent,
            size,
            alloc,
            modified,
            files,
            first_child: 0,
            child_count: 0,
        };
    }

    pub fn len(&self) -> usize {
        self.tree.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tree.nodes.is_empty()
    }

    pub fn set_parent(&mut self, id: Id, parent: Id) {
        self.tree.nodes[id as usize].parent = parent;
    }

    pub fn unreadable(&mut self) {
        self.tree.unreadable += 1;
    }

    pub fn note(&mut self, n: impl Into<String>) {
        self.tree.notes.push(n.into());
    }

    /// Links children, adds sizes up the tree and sorts every folder largest first.
    /// Nodes that can't reach the root (orphans) are dropped from the listing.
    pub fn finish(mut self, scan_ms: u64) -> Tree {
        let t = &mut self.tree;
        t.scan_ms = scan_ms;
        let n = t.nodes.len();
        // Count children per parent, then lay them out (counting sort).
        let mut counts = vec![0u32; n];
        for (i, node) in t.nodes.iter().enumerate().skip(1) {
            let p = node.parent as usize;
            if p < n && p != i {
                counts[p] += 1;
            }
        }
        let mut start = vec![0u32; n];
        let mut acc = 0u32;
        for i in 0..n {
            start[i] = acc;
            acc += counts[i];
        }
        let mut children = vec![0u32; acc as usize];
        let mut fill = start.clone();
        for (i, node) in t.nodes.iter().enumerate().skip(1) {
            let p = node.parent as usize;
            if p < n && p != i {
                children[fill[p] as usize] = i as u32;
                fill[p] += 1;
            }
        }
        for i in 0..n {
            t.nodes[i].first_child = start[i];
            t.nodes[i].child_count = counts[i];
        }
        t.children = children;

        // Depth-first order from the root (also skips orphans and any cycle).
        let mut order = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        let mut stack = vec![ROOT];
        seen[0] = true;
        while let Some(id) = stack.pop() {
            order.push(id);
            let node = t.nodes[id as usize];
            for &c in &t.children
                [node.first_child as usize..(node.first_child + node.child_count) as usize]
            {
                if !seen[c as usize] {
                    seen[c as usize] = true;
                    stack.push(c);
                }
            }
        }
        // Sizes bottom-up. Times more than a day in the future (bad clocks, odd
        // archives) don't make a folder look recently used.
        let latest = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32 + 86_400).unwrap_or(u32::MAX);
        for &id in order.iter().rev() {
            let node = t.nodes[id as usize];
            if node.is_dir() {
                let (mut size, mut alloc, mut files, mut modified) =
                    (node.size, node.alloc, 0u32, 0u32);
                for &c in &t.children
                    [node.first_child as usize..(node.first_child + node.child_count) as usize]
                {
                    if !seen[c as usize] {
                        continue;
                    }
                    let k = &t.nodes[c as usize];
                    size += k.size;
                    alloc += k.alloc;
                    files += k.files;
                    if k.modified <= latest {
                        modified = modified.max(k.modified);
                    }
                }
                let m = &mut t.nodes[id as usize];
                m.size = size;
                m.alloc = alloc;
                m.files = files;
                if modified > 0 {
                    m.modified = modified;
                }
            }
        }
        // Orphans out of every listing; then sort children largest (on disk) first.
        for i in 0..n {
            let node = t.nodes[i];
            let range = node.first_child as usize..(node.first_child + node.child_count) as usize;
            let kids = &mut t.children[range];
            if kids.iter().any(|&c| !seen[c as usize]) {
                let mut keep: Vec<u32> =
                    kids.iter().copied().filter(|&c| seen[c as usize]).collect();
                let k = keep.len();
                keep.resize(kids.len(), 0);
                kids.copy_from_slice(&keep);
                t.nodes[i].child_count = k as u32;
            }
            let node = t.nodes[i];
            let nodes = &t.nodes;
            t.children[node.first_child as usize..(node.first_child + node.child_count) as usize]
                .sort_unstable_by(|a, b| {
                    nodes[*b as usize]
                        .alloc
                        .cmp(&nodes[*a as usize].alloc)
                        .then(nodes[*b as usize].size.cmp(&nodes[*a as usize].size))
                });
        }
        self.tree
    }
}

impl Tree {
    pub fn node(&self, id: Id) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn name(&self, id: Id) -> &str {
        let n = &self.nodes[id as usize];
        &self.names[n.name_off as usize..n.name_off as usize + n.name_len as usize]
    }

    /// Children, largest first (removed ones included, with zero size, flagged GONE).
    pub fn children(&self, id: Id) -> &[Id] {
        let n = &self.nodes[id as usize];
        &self.children[n.first_child as usize..(n.first_child + n.child_count) as usize]
    }

    pub fn parent(&self, id: Id) -> Option<Id> {
        if id == ROOT {
            None
        } else {
            Some(self.nodes[id as usize].parent)
        }
    }

    /// Root first.
    pub fn ancestors(&self, id: Id) -> Vec<Id> {
        let mut out = vec![id];
        let mut cur = id;
        while let Some(p) = self.parent(cur) {
            if out.len() > 4096 {
                break;
            }
            out.push(p);
            cur = p;
        }
        out.reverse();
        out
    }

    pub fn path(&self, id: Id) -> PathBuf {
        let mut p = self.root_path.clone();
        for a in self.ancestors(id).into_iter().skip(1) {
            p.push(self.name(a));
        }
        p
    }

    /// The node at a path below the root, if it was scanned.
    pub fn find(&self, path: &Path) -> Option<Id> {
        let rel = path.strip_prefix(&self.root_path).ok()?;
        let mut cur = ROOT;
        for part in rel.components() {
            let part = part.as_os_str().to_string_lossy();
            cur = *self
                .children(cur)
                .iter()
                .find(|&&c| self.name(c).eq_ignore_ascii_case(&part))?;
        }
        Some(cur)
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    /// Every node below `id` (not `id` itself), depth first.
    pub fn descendants(&self, id: Id) -> Descendants<'_> {
        Descendants {
            tree: self,
            stack: self.children(id).iter().rev().copied().collect(),
        }
    }

    /// Marks a node removed (recycled, deleted, moved) and takes its size off every folder above it.
    pub fn remove(&mut self, id: Id) {
        if id == ROOT || self.nodes[id as usize].has(GONE) {
            return;
        }
        let n = self.nodes[id as usize];
        for a in self.ancestors(id).into_iter().rev().skip(1) {
            let p = &mut self.nodes[a as usize];
            p.size = p.size.saturating_sub(n.size);
            p.alloc = p.alloc.saturating_sub(n.alloc);
            p.files = p.files.saturating_sub(n.files);
        }
        let ids: Vec<Id> = std::iter::once(id).chain(self.descendants(id)).collect();
        for d in ids {
            let m = &mut self.nodes[d as usize];
            m.flags |= GONE;
            m.size = 0;
            m.alloc = 0;
            m.files = 0;
        }
    }
}

pub struct Descendants<'a> {
    tree: &'a Tree,
    stack: Vec<Id>,
}

impl Iterator for Descendants<'_> {
    type Item = Id;
    fn next(&mut self) -> Option<Id> {
        let id = self.stack.pop()?;
        self.stack.extend(self.tree.children(id).iter().rev());
        Some(id)
    }
}

/// FILETIME (100 ns since 1601) to Unix seconds, clamped to u32.
pub fn filetime_to_unix(ft: u64) -> u32 {
    const EPOCH_DIFF: u64 = 11_644_473_600;
    let secs = ft / 10_000_000;
    secs.saturating_sub(EPOCH_DIFF).min(u32::MAX as u64) as u32
}

#[cfg(test)]
pub(crate) fn sample() -> Tree {
    // root
    //   games/ (big.pak 9000, small.bin 100)
    //   docs/  (a.txt 10)
    //   video.mkv 500
    let mut b = Builder::new(Path::new(r"D:\"), Method::Walk);
    let games = b.add(ROOT, "games", DIR, 0, 0, 0);
    let docs = b.add(ROOT, "docs", DIR, 0, 0, 0);
    b.add(games, "big.pak", 0, 9000, 12288, 1_700_000_000);
    b.add(games, "small.bin", 0, 100, 4096, 1_600_000_000);
    b.add(docs, "a.txt", 0, 10, 4096, 1_650_000_000);
    b.add(ROOT, "video.mkv", 0, 500, 500, 1_500_000_000);
    b.finish(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_add_up_and_sort() {
        let t = sample();
        let root = t.node(ROOT);
        assert_eq!(root.size, 9610);
        assert_eq!(root.alloc, 12288 + 4096 + 4096 + 500);
        assert_eq!(root.files, 4);
        let kids: Vec<&str> = t.children(ROOT).iter().map(|&c| t.name(c)).collect();
        assert_eq!(kids, ["games", "docs", "video.mkv"]); // by size on disk
        let games = t.children(ROOT)[0];
        assert_eq!(t.node(games).modified, 1_700_000_000);
        assert_eq!(
            t.path(t.children(games)[0]),
            PathBuf::from(r"D:\games\big.pak")
        );
        assert_eq!(
            t.find(Path::new(r"D:\GAMES\small.bin")),
            Some(t.children(games)[1])
        );
        assert_eq!(t.descendants(ROOT).count(), 6);
    }

    #[test]
    fn remove_takes_size_off_parents() {
        let mut t = sample();
        let games = t.children(ROOT)[0];
        let big = t.children(games)[0];
        t.remove(big);
        assert_eq!(t.node(games).size, 100);
        assert_eq!(t.node(ROOT).size, 610);
        assert_eq!(t.node(ROOT).files, 3);
        assert!(t.node(big).has(GONE));
        t.remove(big); // twice is harmless
        assert_eq!(t.node(ROOT).size, 610);
        t.remove(games);
        assert_eq!(t.node(ROOT).size, 510);
        assert!(t.node(t.children(games)[1]).has(GONE));
    }

    #[test]
    fn orphans_are_dropped() {
        let mut b = Builder::new(Path::new(r"C:\"), Method::Mft);
        let a = b.add(ROOT, "a", DIR, 0, 0, 0);
        b.add(a, "f", 0, 5, 5, 0);
        b.add(999, "lost", 0, 50, 50, 0); // parent never seen
        let t = b.finish(0);
        assert_eq!(t.node(ROOT).size, 5);
        assert_eq!(t.descendants(ROOT).count(), 2);
    }

    #[test]
    fn filetime() {
        assert_eq!(filetime_to_unix(116_444_736_000_000_000), 0);
        assert_eq!(filetime_to_unix(0), 0);
        assert_eq!(filetime_to_unix(133_000_000_000_000_000), 1_655_526_400);
    }
}
