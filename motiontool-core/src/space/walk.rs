//! The scan without admin rights: every folder is listed with
//! `FindFirstFileExW` (large fetch, no short names), many folders at once.
//!
//! Junctions and symbolic links are listed but never followed, so nothing is
//! counted twice through a link. Hard links can't be told apart this way
//! (that needs the MFT), so on a system drive Windows\WinSxS looks larger than
//! it really is; the tree carries a note saying so.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    GetCompressedFileSizeW, GetDiskFreeSpaceW, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};

use super::tree::{self, Builder, Id, Method, Tree, ROOT};
use super::Progress;
use crate::{Error, Result};

const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;
const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_SPARSE: u32 = 0x200;
const ATTR_REPARSE: u32 = 0x400;
const ATTR_COMPRESSED: u32 = 0x800;
const ATTR_OFFLINE: u32 = 0x1000;
const ATTR_RECALL_ON_OPEN: u32 = 0x40000;
const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x400000;

const TAG_MOUNT_POINT: u32 = 0xA000_0003;
const TAG_SYMLINK: u32 = 0xA000_000C;
const TAG_APPEXECLINK: u32 = 0x8000_001B;

/// A reparse point that leads somewhere else (as opposed to a cloud file or dedup chunk).
pub fn is_link_tag(tag: u32) -> bool {
    matches!(tag, TAG_MOUNT_POINT | TAG_SYMLINK | TAG_APPEXECLINK)
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `\\?\C:\x` for long paths.
pub(crate) fn long(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.starts_with(r"\\?\") {
        s.into_owned()
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{s}")
    }
}

struct Entry {
    name: String,
    attrs: u32,
    tag: u32,
    size: u64,
    modified: u64,
}

/// Lists one folder. None if it can't be read.
fn list(dir: &Path) -> Option<Vec<Entry>> {
    let pattern = wide(&format!(r"{}\*", long(dir).trim_end_matches('\\')));
    let mut data = WIN32_FIND_DATAW::default();
    let h = unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            &mut data as *mut _ as *mut _,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    }
    .ok()?;
    let mut out = Vec::new();
    loop {
        let len = data
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(data.cFileName.len());
        let name = String::from_utf16_lossy(&data.cFileName[..len]);
        if name != "." && name != ".." {
            out.push(Entry {
                name,
                attrs: data.dwFileAttributes,
                tag: data.dwReserved0,
                size: ((data.nFileSizeHigh as u64) << 32) | data.nFileSizeLow as u64,
                modified: ((data.ftLastWriteTime.dwHighDateTime as u64) << 32)
                    | data.ftLastWriteTime.dwLowDateTime as u64,
            });
        }
        if unsafe { FindNextFileW(h, &mut data) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindClose(h);
    }
    Some(out)
}

/// Bytes per cluster of the volume holding `path` (4096 if unknown).
pub fn cluster_size(path: &Path) -> u64 {
    let s = path.to_string_lossy();
    let root = if s.len() >= 2 && s.as_bytes()[1] == b':' {
        format!("{}\\", &s[..2])
    } else {
        return 4096;
    };
    let w = wide(&root);
    let (mut spc, mut bps, mut free, mut total) = (0u32, 0u32, 0u32, 0u32);
    match unsafe {
        GetDiskFreeSpaceW(
            PCWSTR(w.as_ptr()),
            Some(&mut spc),
            Some(&mut bps),
            Some(&mut free),
            Some(&mut total),
        )
    } {
        Ok(()) if spc > 0 && bps > 0 => spc as u64 * bps as u64,
        _ => 4096,
    }
}

fn compressed_size(path: &Path) -> Option<u64> {
    let w = wide(&long(path));
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(PCWSTR(w.as_ptr()), Some(&mut high)) };
    if low == u32::MAX {
        return None;
    }
    Some(((high as u64) << 32) | low as u64)
}

enum Msg {
    /// Entries of folder `parent`, whose first entry gets id `first`.
    Listed {
        parent: Id,
        first: Id,
        dir: PathBuf,
        entries: Vec<Entry>,
    },
    Unreadable,
}

/// Walks `root` (a drive or folder). `cancel` stops it early with `Err(Cancelled)`.
pub fn scan(root: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Tree> {
    let started = Instant::now();
    if !root.is_dir() {
        return Err(Error::Other(format!("{} isn't a folder", root.display())));
    }
    let cluster = cluster_size(root);
    let next_id = Arc::new(AtomicU32::new(1));
    let files = Arc::new(AtomicU64::new(0));
    let (tx, rx) = channel::<Msg>();
    let root_buf = root.to_path_buf();
    let mut b = Builder::new(root, Method::Walk);
    let mut last = Instant::now();
    std::thread::scope(|sc| {
        let files_w = files.clone();
        sc.spawn(move || rayon::scope(|s| visit(s, root_buf, ROOT, tx, next_id, files_w, cancel)));
        for msg in rx {
            match msg {
                Msg::Unreadable => b.unreadable(),
                Msg::Listed {
                    parent,
                    first,
                    dir,
                    entries,
                } => {
                    for (i, e) in entries.into_iter().enumerate() {
                        let id = first + i as u32;
                        let link = e.attrs & ATTR_REPARSE != 0 && is_link_tag(e.tag);
                        let cloud = e.attrs
                            & (ATTR_OFFLINE | ATTR_RECALL_ON_OPEN | ATTR_RECALL_ON_DATA_ACCESS)
                            != 0;
                        let mut flags = 0u8;
                        if e.attrs & ATTR_DIRECTORY != 0 {
                            flags |= tree::DIR;
                        }
                        if link {
                            flags |= tree::LINK;
                        }
                        if e.attrs & (ATTR_HIDDEN | ATTR_SYSTEM) == (ATTR_HIDDEN | ATTR_SYSTEM) {
                            flags |= tree::SYSTEM;
                        }
                        if cloud {
                            flags |= tree::CLOUD;
                        }
                        let (size, alloc) = if flags & (tree::DIR | tree::LINK) != 0 {
                            (0, 0)
                        } else if cloud {
                            (e.size, 0)
                        } else if e.attrs & (ATTR_COMPRESSED | ATTR_SPARSE) != 0 {
                            (
                                e.size,
                                compressed_size(&dir.join(&e.name))
                                    .unwrap_or(e.size)
                                    .div_ceil(cluster)
                                    * cluster,
                            )
                        } else {
                            (e.size, e.size.div_ceil(cluster) * cluster)
                        };
                        b.put(
                            id,
                            parent,
                            &e.name,
                            flags,
                            size,
                            alloc,
                            tree::filetime_to_unix(e.modified),
                        );
                    }
                    if last.elapsed().as_millis() >= 100 {
                        last = Instant::now();
                        progress(&Progress {
                            phase: "Reading folders",
                            files: files.load(Ordering::Relaxed),
                            current: dir.display().to_string(),
                            fraction: None,
                        });
                    }
                }
            }
        }
    });
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    if root.parent().is_none() && root.join("Windows").join("WinSxS").is_dir() {
        b.note("Without admin rights hard links can't be detected, so Windows\\WinSxS is counted once per link and looks bigger than it is. Restart as admin for exact numbers (and a much faster scan).");
    }
    Ok(b.finish(started.elapsed().as_millis() as u64))
}

fn visit<'s>(
    s: &rayon::Scope<'s>,
    dir: PathBuf,
    id: Id,
    tx: Sender<Msg>,
    next_id: Arc<AtomicU32>,
    files: Arc<AtomicU64>,
    cancel: &'s AtomicBool,
) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let Some(entries) = list(&dir) else {
        let _ = tx.send(Msg::Unreadable);
        return;
    };
    let first = next_id.fetch_add(entries.len() as u32, Ordering::Relaxed);
    let subdirs: Vec<(PathBuf, Id)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.attrs & ATTR_DIRECTORY != 0 && !(e.attrs & ATTR_REPARSE != 0 && is_link_tag(e.tag))
        })
        .map(|(i, e)| (dir.join(&e.name), first + i as u32))
        .collect();
    files.fetch_add((entries.len() - subdirs.len()) as u64, Ordering::Relaxed);
    let _ = tx.send(Msg::Listed {
        parent: id,
        first,
        dir,
        entries,
    });
    for (path, child) in subdirs {
        let (tx, next_id, files) = (tx.clone(), next_id.clone(), files.clone());
        s.spawn(move |s| visit(s, path, child, tx, next_id, files, cancel));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn walks_a_folder() {
        let d = TempDir::new();
        std::fs::create_dir_all(d.path().join("a").join("b")).unwrap();
        std::fs::write(d.path().join("a").join("one.bin"), vec![0u8; 5000]).unwrap();
        std::fs::write(d.path().join("a").join("b").join("two.bin"), vec![0u8; 300]).unwrap();
        std::fs::write(d.path().join("top.txt"), b"hi").unwrap();
        let cancel = AtomicBool::new(false);
        let t = scan(d.path(), &cancel, &mut |_| {}).unwrap();
        assert_eq!(t.node(ROOT).size, 5302);
        assert_eq!(t.node(ROOT).files, 3);
        let a = t.find(&d.path().join("a")).unwrap();
        assert!(t.node(a).is_dir());
        assert_eq!(t.node(a).size, 5300);
        assert!(t.node(ROOT).alloc >= 5302);
        assert_eq!(
            t.path(
                t.find(&d.path().join("a").join("b").join("two.bin"))
                    .unwrap()
            ),
            d.path().join("a").join("b").join("two.bin")
        );
    }

    #[test]
    fn cancel_stops_it() {
        let d = TempDir::new();
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            scan(d.path(), &cancel, &mut |_| {}),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn link_tags() {
        assert!(is_link_tag(0xA000_0003));
        assert!(!is_link_tag(0x9000_601A)); // OneDrive cloud file: a real folder
    }
}
