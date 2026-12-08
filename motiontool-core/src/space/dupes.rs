//! Duplicate files: same size → same first and last 64 KB → same full BLAKE3
//! hash. Only files with identical contents end up in a group.
//!
//! Skipped: cloud placeholders (reading them would download them), links and
//! extra hard-link names, the Windows folder, and system files unless asked.
//! Two names for one file on disk (a hard link) are never called duplicates.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use rayon::prelude::*;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};

use super::find::{is_file, is_within};
use super::tree::{self, Id, Tree, ROOT};
use super::Progress;
use crate::{Error, Result};

const PARTIAL: u64 = 64 * 1024;

/// (volume serial, file index)
type FileId = (u32, u64);

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub min_size: u64,
    pub include_system: bool,
    /// Folders left out (the Windows folder is always left out).
    pub skip: Vec<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            min_size: 1 << 20,
            include_system: false,
            skip: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub size: u64,
    pub hash: [u8; 32],
    pub files: Vec<Id>,
}

impl Group {
    /// Space freed by keeping one copy.
    pub fn wasted(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Keep {
    Newest,
    Oldest,
    ShortestPath,
    /// The copy inside this folder (the newest copy if none is).
    InFolder(PathBuf),
}

impl Keep {
    pub fn label(&self) -> String {
        match self {
            Keep::Newest => "Keep the newest".into(),
            Keep::Oldest => "Keep the oldest".into(),
            Keep::ShortestPath => "Keep the shortest path".into(),
            Keep::InFolder(p) => format!("Keep the copy in {}", p.display()),
        }
    }
}

/// Which copy of a group to keep.
pub fn keeper(t: &Tree, g: &Group, rule: &Keep) -> Id {
    let newest = || {
        *g.files
            .iter()
            .max_by_key(|&&id| (t.node(id).modified, std::cmp::Reverse(id)))
            .unwrap_or(&g.files[0])
    };
    match rule {
        Keep::Newest => newest(),
        Keep::Oldest => *g
            .files
            .iter()
            .min_by_key(|&&id| (t.node(id).modified, id))
            .unwrap_or(&g.files[0]),
        Keep::ShortestPath => *g
            .files
            .iter()
            .min_by_key(|&&id| (t.path(id).as_os_str().len(), id))
            .unwrap_or(&g.files[0]),
        Keep::InFolder(dir) => g
            .files
            .iter()
            .copied()
            .find(|&id| is_within(&t.path(id), dir))
            .unwrap_or_else(newest),
    }
}

fn partial_hash(path: &Path, size: u64) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; PARTIAL as usize];
    let n = read_up_to(&mut f, &mut buf)?;
    h.update(&buf[..n]);
    if size > 2 * PARTIAL {
        f.seek(SeekFrom::End(-(PARTIAL as i64))).ok()?;
        let n = read_up_to(&mut f, &mut buf)?;
        h.update(&buf[..n]);
    }
    Some(*h.finalize().as_bytes())
}

fn read_up_to(f: &mut File, buf: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some(n)
}

/// (volume serial, file index): the same for every name of one file.
fn file_id(f: &File) -> Option<(u32, u64)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.ok()?;
    Some((
        info.dwVolumeSerialNumber,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    ))
}

fn full_hash(path: &Path, done: &AtomicU64, cancel: &AtomicBool) -> Option<([u8; 32], (u32, u64))> {
    let mut f = File::open(path).ok()?;
    let id = file_id(&f)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                h.update(&buf[..n]);
                done.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    Some((*h.finalize().as_bytes(), id))
}

/// Finds duplicate files below `under`. Groups come back biggest waste first.
pub fn find(
    t: &Tree,
    under: Id,
    opts: &Options,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> Result<Vec<Group>> {
    let windows = std::env::var_os("WINDIR").map(PathBuf::from);
    let mut skip: Vec<Id> = opts.skip.iter().filter_map(|p| t.find(p)).collect();
    if let Some(w) = windows.as_deref().and_then(|w| t.find(w)) {
        skip.push(w);
    }

    // 1. Same size.
    let mut by_size: HashMap<u64, Vec<Id>> = HashMap::new();
    let mut stack = vec![under];
    while let Some(d) = stack.pop() {
        for &c in t.children(d) {
            let n = t.node(c);
            if n.is_dir() {
                if !n.has(tree::LINK | tree::GONE)
                    && !skip.contains(&c)
                    && (opts.include_system || !n.has(tree::SYSTEM))
                {
                    stack.push(c);
                }
                continue;
            }
            if is_file(t, c)
                && n.size >= opts.min_size.max(1)
                && !n.has(tree::CLOUD)
                && (opts.include_system || !n.has(tree::SYSTEM))
            {
                by_size.entry(n.size).or_default().push(c);
            }
        }
    }
    let candidates: Vec<(u64, Vec<Id>)> =
        by_size.into_iter().filter(|(_, v)| v.len() > 1).collect();
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }

    // 2. Same start and end.
    let count: usize = candidates.iter().map(|(_, v)| v.len()).sum();
    progress(&Progress {
        phase: "Comparing the start and end of files",
        files: count as u64,
        current: String::new(),
        fraction: Some(0.0),
    });
    let with_paths: Vec<(u64, Vec<(Id, PathBuf)>)> = candidates
        .into_iter()
        .map(|(s, v)| (s, v.into_iter().map(|id| (id, t.path(id))).collect()))
        .collect();
    let partial: Vec<(u64, Vec<(Id, PathBuf)>)> = with_paths
        .into_par_iter()
        .flat_map_iter(|(size, files)| {
            if cancel.load(Ordering::Relaxed) {
                return Vec::new();
            }
            let mut groups: HashMap<[u8; 32], Vec<(Id, PathBuf)>> = HashMap::new();
            for (id, p) in files {
                if let Some(h) = partial_hash(&p, size) {
                    groups.entry(h).or_default().push((id, p));
                }
            }
            groups
                .into_values()
                .filter(|g| g.len() > 1)
                .map(|g| (size, g))
                .collect::<Vec<_>>()
        })
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }

    // 3. Same full hash (files over 128 KB; smaller ones were read whole already).
    let total_bytes: u64 = partial
        .iter()
        .filter(|(s, _)| *s > 2 * PARTIAL)
        .map(|(s, g)| s * g.len() as u64)
        .sum();
    let done = AtomicU64::new(0);
    let finished = AtomicBool::new(false);
    let mut groups: Vec<Group> = Vec::new();
    std::thread::scope(|sc| {
        let work = sc.spawn(|| {
            let r: Vec<Group> = partial
                .par_iter()
                .flat_map_iter(|(size, files)| {
                    let mut by_hash: HashMap<[u8; 32], Vec<(Id, FileId)>> = HashMap::new();
                    for (id, p) in files {
                        let r = if *size > 2 * PARTIAL {
                            full_hash(p, &done, cancel)
                        } else {
                            // Already read whole: the partial hash is the full hash.
                            File::open(p)
                                .ok()
                                .and_then(|f| file_id(&f))
                                .and_then(|fid| partial_hash(p, *size).map(|h| (h, fid)))
                        };
                        if let Some((h, fid)) = r {
                            let v = by_hash.entry(h).or_default();
                            if !v.iter().any(|(_, f)| *f == fid) {
                                v.push((*id, fid));
                            }
                        }
                    }
                    by_hash
                        .into_iter()
                        .filter(|(_, v)| v.len() > 1)
                        .map(|(hash, v)| Group {
                            size: *size,
                            hash,
                            files: v.into_iter().map(|(id, _)| id).collect(),
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            finished.store(true, Ordering::Relaxed);
            r
        });
        let started = Instant::now();
        while !finished.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let d = done.load(Ordering::Relaxed);
            let fraction = if total_bytes > 0 {
                (d as f32 / total_bytes as f32).min(1.0)
            } else {
                1.0
            };
            let rate = d as f64 / started.elapsed().as_secs_f64().max(0.1);
            let left = if rate > 0.0 && total_bytes > d {
                format!(
                    "about {} s left",
                    ((total_bytes - d) as f64 / rate).ceil() as u64
                )
            } else {
                String::new()
            };
            progress(&Progress {
                phase: "Hashing possible duplicates",
                files: count as u64,
                current: format!(
                    "{} of {} {left}",
                    crate::format::bytes(d),
                    crate::format::bytes(total_bytes)
                ),
                fraction: Some(fraction),
            });
        }
        groups = work.join().unwrap_or_default();
    });
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    for g in &mut groups {
        g.files.sort_by_key(|&id| t.path(id));
    }
    groups.sort_by(|a, b| {
        b.wasted()
            .cmp(&a.wasted())
            .then(a.files[0].cmp(&b.files[0]))
    });
    Ok(groups)
}

/// Nodes a group may still use (some may have been removed since).
pub fn live(t: &Tree, g: &Group) -> Vec<Id> {
    g.files
        .iter()
        .copied()
        .filter(|&id| !t.node(id).has(tree::GONE))
        .collect()
}

/// Every group below the root, for tests and the CLI.
pub fn find_all(t: &Tree, opts: &Options, cancel: &AtomicBool) -> Result<Vec<Group>> {
    find(t, ROOT, opts, cancel, &mut |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::walk;
    use crate::testutil::TempDir;

    #[test]
    fn finds_only_identical_files() {
        let d = TempDir::new();
        let p = d.path();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let mut big_changed_middle = big.clone();
        big_changed_middle[150_000] ^= 1; // same size, start and end: only the full hash tells
        std::fs::create_dir_all(p.join("a")).unwrap();
        std::fs::create_dir_all(p.join("b")).unwrap();
        std::fs::write(p.join("a").join("one.bin"), &big).unwrap();
        std::fs::write(p.join("b").join("copy.bin"), &big).unwrap();
        std::fs::write(p.join("b").join("almost.bin"), &big_changed_middle).unwrap();
        std::fs::write(p.join("a").join("small1.txt"), b"same small text").unwrap();
        std::fs::write(p.join("b").join("small2.txt"), b"same small text").unwrap();
        std::fs::write(p.join("b").join("other.txt"), b"diff small text").unwrap();
        // A hard link is the same file, not a duplicate.
        std::fs::hard_link(
            p.join("a").join("one.bin"),
            p.join("a").join("one-link.bin"),
        )
        .unwrap();

        let cancel = AtomicBool::new(false);
        let t = walk::scan(p, &cancel, &mut |_| {}).unwrap();
        let opts = Options {
            min_size: 1,
            ..Default::default()
        };
        let groups = find_all(&t, &opts, &cancel).unwrap();
        let names: Vec<Vec<&str>> = groups
            .iter()
            .map(|g| g.files.iter().map(|&id| t.name(id)).collect())
            .collect();
        assert_eq!(groups.len(), 2, "{names:?}");
        assert_eq!(
            groups[0].files.len(),
            2,
            "one.bin and copy.bin, not the hard link: {names:?}"
        );
        assert!(names[0].contains(&"copy.bin"));
        assert!(!names[0].contains(&"almost.bin"));
        assert_eq!(groups[0].wasted(), 300_000);
        assert_eq!(names[1], ["small1.txt", "small2.txt"]);

        let k = keeper(&t, &groups[0], &Keep::InFolder(p.join("b")));
        assert_eq!(t.name(k), "copy.bin");
        let k = keeper(&t, &groups[0], &Keep::ShortestPath);
        assert!(["one.bin", "copy.bin", "one-link.bin"].contains(&t.name(k)));
    }
}
