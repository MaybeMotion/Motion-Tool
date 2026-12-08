//! Largest files, filters, and suggestions of what's usually safe to clear.

use std::collections::BinaryHeap;
use std::path::{Path, PathBuf};

use super::tree::{self, Id, Tree, ROOT};
use super::Kind;

pub const DAY: u32 = 86_400;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// Empty = every kind.
    pub kinds: Vec<Kind>,
    pub min_size: u64,
    /// Only files not modified for this many days.
    pub older_than_days: Option<u32>,
    /// Text the file name must contain (case-insensitive).
    pub text: String,
}

impl Filter {
    pub fn matches(&self, t: &Tree, id: Id, now: u32) -> bool {
        let n = t.node(id);
        if n.size < self.min_size {
            return false;
        }
        if let Some(d) = self.older_than_days {
            if n.modified == 0 || now.saturating_sub(n.modified) < d * DAY {
                return false;
            }
        }
        if !self.kinds.is_empty() && !self.kinds.contains(&Kind::of(t.name(id))) {
            return false;
        }
        if !self.text.is_empty() && !t.name(id).to_lowercase().contains(&self.text.to_lowercase()) {
            return false;
        }
        true
    }
}

/// A file that counts: not a folder, link, extra hard-link name or removed.
pub fn is_file(t: &Tree, id: Id) -> bool {
    let n = t.node(id);
    !n.is_dir() && !n.has(tree::LINK | tree::HARDLINK | tree::GONE)
}

/// The `n` largest files below `under` that pass the filter, largest first (by size).
pub fn largest(t: &Tree, under: Id, filter: &Filter, n: usize, now: u32) -> Vec<Id> {
    let mut heap: BinaryHeap<std::cmp::Reverse<(u64, Id)>> = BinaryHeap::with_capacity(n + 1);
    let plain =
        filter.kinds.is_empty() && filter.older_than_days.is_none() && filter.text.is_empty();
    for id in t.descendants(under) {
        if !is_file(t, id) {
            continue;
        }
        let size = t.node(id).size;
        if heap.len() == n && heap.peek().is_some_and(|m| size <= m.0 .0) {
            continue; // cheap reject before the filter
        }
        if !plain && !filter.matches(t, id, now) || size < filter.min_size {
            continue;
        }
        heap.push(std::cmp::Reverse((size, id)));
        if heap.len() > n {
            heap.pop();
        }
    }
    let mut v: Vec<(u64, Id)> = heap.into_iter().map(|r| r.0).collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.0));
    v.into_iter().map(|(_, id)| id).collect()
}

/// Space by file kind below a folder.
pub fn by_kind(t: &Tree, under: Id) -> Vec<(Kind, u64, u32)> {
    let mut acc: std::collections::HashMap<Kind, (u64, u32)> = Default::default();
    for id in t.descendants(under) {
        if is_file(t, id) {
            let e = acc.entry(Kind::of(t.name(id))).or_default();
            e.0 += t.node(id).alloc;
            e.1 += 1;
        }
    }
    let mut v: Vec<(Kind, u64, u32)> = acc.into_iter().map(|(k, (b, n))| (k, b, n)).collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    v
}

// ---------------------------------------------------------------- suggestions

#[derive(Clone, Debug, PartialEq)]
pub enum Advice {
    /// Review the items and recycle what you don't need.
    Review,
    /// A Windows file: never deleted here; change the setting instead.
    Setting {
        /// Tweak id on the Optimise page, if one controls it.
        tweak: Option<&'static str>,
        /// A Windows settings dialog to open.
        command: Option<&'static str>,
        label: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub id: &'static str,
    pub title: String,
    pub why: String,
    pub items: Vec<Id>,
    pub bytes: u64,
    pub advice: Advice,
}

/// Where the user's folders are, for the rules (tests pass their own).
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub downloads: Option<PathBuf>,
    pub windows: Option<PathBuf>,
}

impl Places {
    pub fn system() -> Places {
        let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
        Places {
            downloads: downloads_folder().or_else(|| profile.map(|p| p.join("Downloads"))),
            windows: std::env::var_os("WINDIR").map(PathBuf::from),
        }
    }
}

fn downloads_folder() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn under(t: &Tree, p: &Option<PathBuf>) -> Option<Id> {
    p.as_deref().and_then(|p| t.find(p))
}

fn child_named(t: &Tree, dir: Id, name: &str) -> Option<Id> {
    t.children(dir)
        .iter()
        .copied()
        .find(|&c| t.name(c).eq_ignore_ascii_case(name))
}

fn age_days(t: &Tree, id: Id, now: u32) -> u32 {
    let m = t.node(id).modified;
    if m == 0 {
        0
    } else {
        now.saturating_sub(m) / DAY
    }
}

fn total(t: &Tree, items: &[Id]) -> u64 {
    items.iter().map(|&i| t.node(i).alloc).sum()
}

const STALE_DAYS: u32 = 30;
const BIG_VIDEO: u64 = 1 << 30;
const BIG_IMAGE: u64 = 100 << 20;

/// What's usually safe to clear (or worth knowing about), biggest first.
pub fn suggestions(t: &Tree, places: &Places, now: u32) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let windows = under(t, &places.windows);
    let in_windows = |id: Id| windows.is_some_and(|w| t.ancestors(id).contains(&w));

    // Old installers in Downloads.
    if let Some(dl) = under(t, &places.downloads) {
        let items: Vec<Id> = t
            .descendants(dl)
            .filter(|&id| is_file(t, id) && age_days(t, id, now) >= STALE_DAYS)
            .filter(|&id| {
                let n = t.name(id).to_ascii_lowercase();
                Kind::of(&n) == Kind::Installer
                    || n.ends_with(".exe")
                    || (Kind::of(&n) == Kind::DiskImage)
            })
            .collect();
        if !items.is_empty() {
            out.push(Suggestion {
                id: "old-installers",
                title: "Old installers in Downloads".into(),
                why: format!("Setup files untouched for over {STALE_DAYS} days. Once a program is installed its installer isn't needed; you can download it again."),
                bytes: total(t, &items),
                items,
                advice: Advice::Review,
            });
        }
    }

    let files: Vec<Id> = t.descendants(ROOT).filter(|&id| is_file(t, id)).collect();

    // Disk images and virtual machine disks.
    let items: Vec<Id> = files
        .iter()
        .copied()
        .filter(|&id| {
            Kind::of(t.name(id)) == Kind::DiskImage
                && t.node(id).size >= BIG_IMAGE
                && !in_windows(id)
        })
        .collect();
    if !items.is_empty() {
        out.push(Suggestion {
            id: "disk-images",
            title: "Disk images and virtual machine disks".into(),
            why: "ISOs, VHD/VHDX, VMDK and VDI files. Keep the disks of virtual machines you still use; old ISOs can usually be downloaded again.".into(),
            bytes: total(t, &items),
            items,
            advice: Advice::Review,
        });
    }

    // Huge videos.
    let items: Vec<Id> = files
        .iter()
        .copied()
        .filter(|&id| Kind::of(t.name(id)) == Kind::Video && t.node(id).size >= BIG_VIDEO)
        .collect();
    if !items.is_empty() {
        out.push(Suggestion {
            id: "huge-videos",
            title: "Videos over 1 GB".into(),
            why: "Recordings and downloads. Worth a look: old game clips and raw recordings add up quickly.".into(),
            bytes: total(t, &items),
            items,
            advice: Advice::Review,
        });
    }

    // Stale Rust target folders and node_modules.
    let mut rust = Vec::new();
    let mut node = Vec::new();
    let mut stack = vec![ROOT];
    while let Some(d) = stack.pop() {
        for &c in t.children(d) {
            let n = t.node(c);
            if !n.is_dir() || n.has(tree::LINK | tree::GONE) {
                continue;
            }
            let name = t.name(c);
            if name.eq_ignore_ascii_case("target")
                && child_named(t, d, "Cargo.toml").is_some()
                && ["CACHEDIR.TAG", ".rustc_info.json", "debug", "release"]
                    .iter()
                    .any(|m| child_named(t, c, m).is_some())
            {
                if age_days(t, c, now) >= STALE_DAYS {
                    rust.push(c);
                }
                continue; // nothing to find inside
            }
            if name.eq_ignore_ascii_case("node_modules") {
                if child_named(t, d, "package.json").is_some() && age_days(t, c, now) >= STALE_DAYS
                {
                    node.push(c);
                }
                continue; // nested node_modules belong to this one
            }
            if !in_windows(c) {
                stack.push(c);
            }
        }
    }
    if !rust.is_empty() {
        out.push(Suggestion {
            id: "rust-target",
            title: "Old Rust build folders (target)".into(),
            why: format!("Build output of Rust projects not built for over {STALE_DAYS} days. Cargo rebuilds it the next time you build."),
            bytes: total(t, &rust),
            items: rust,
            advice: Advice::Review,
        });
    }
    if !node.is_empty() {
        out.push(Suggestion {
            id: "node-modules",
            title: "Old node_modules folders".into(),
            why: format!("JavaScript packages of projects untouched for over {STALE_DAYS} days. `npm install` brings them back."),
            bytes: total(t, &node),
            items: node,
            advice: Advice::Review,
        });
    }

    // Windows' own files at the drive root: explained, never deleted.
    for (name, id, title, why, advice) in [
        (
            "hiberfil.sys",
            "hibernation",
            "Hibernation file (hiberfil.sys)",
            "Holds memory while the PC hibernates, and powers Fast Startup. Turning hibernation off removes it; Windows recreates it if you turn it back on.",
            Advice::Setting { tweak: Some("hibernation"), command: None, label: "Hibernation tweak (Optimise › Essential)" },
        ),
        (
            "pagefile.sys",
            "pagefile",
            "Page file (pagefile.sys)",
            "Windows' virtual memory. Leave it on: without it, programs can crash when RAM runs out and crash dumps can't be saved. Its size is set under Performance Options › Advanced › Virtual memory.",
            Advice::Setting { tweak: None, command: Some("SystemPropertiesPerformance.exe"), label: "Open Performance Options" },
        ),
        (
            "swapfile.sys",
            "swapfile",
            "Swap file (swapfile.sys)",
            "Used by Store apps when they're suspended. Small and managed with the page file.",
            Advice::Setting { tweak: None, command: Some("SystemPropertiesPerformance.exe"), label: "Open Performance Options" },
        ),
    ] {
        if super::is_drive_root(&t.root_path) {
            if let Some(f) = child_named(t, ROOT, name) {
                if t.node(f).size > 0 {
                    out.push(Suggestion { id, title: title.into(), why: why.into(), items: vec![f], bytes: t.node(f).alloc.max(t.node(f).size), advice });
                }
            }
        }
    }

    out.sort_by_key(|s| std::cmp::Reverse(s.bytes));
    out
}

/// True when `p` sits below `dir` (case-insensitive).
pub fn is_within(p: &Path, dir: &Path) -> bool {
    let (p, d) = (
        p.to_string_lossy().to_lowercase(),
        dir.to_string_lossy().to_lowercase(),
    );
    let d = d.trim_end_matches('\\');
    p.starts_with(d) && p.as_bytes().get(d.len()) == Some(&b'\\')
}

#[cfg(test)]
mod tests {
    use super::super::tree::{sample, Builder, Method, DIR};
    use super::*;

    const NOW: u32 = 1_800_000_000;

    #[test]
    fn largest_and_filters() {
        let t = sample();
        let names = |v: Vec<Id>| {
            v.into_iter()
                .map(|i| t.name(i).to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(largest(&t, ROOT, &Filter::default(), 2, NOW)),
            ["big.pak", "video.mkv"]
        );
        let videos = Filter {
            kinds: vec![Kind::Video],
            ..Default::default()
        };
        assert_eq!(names(largest(&t, ROOT, &videos, 10, NOW)), ["video.mkv"]);
        let old = Filter {
            older_than_days: Some((NOW - 1_600_000_000) / DAY),
            ..Default::default()
        };
        assert_eq!(
            names(largest(&t, ROOT, &old, 10, NOW)),
            ["video.mkv", "small.bin"]
        );
        let text = Filter {
            text: "A.TX".into(),
            ..Default::default()
        };
        assert_eq!(names(largest(&t, ROOT, &text, 10, NOW)), ["a.txt"]);
        let big = Filter {
            min_size: 200,
            ..Default::default()
        };
        assert_eq!(largest(&t, ROOT, &big, 10, NOW).len(), 2);
    }

    #[test]
    fn suggests_installers_targets_and_system_files() {
        let old = NOW - 90 * DAY;
        let mut b = Builder::new(Path::new(r"C:\"), Method::Mft);
        let users = b.add(ROOT, "Users", DIR, 0, 0, 0);
        let me = b.add(users, "me", DIR, 0, 0, 0);
        let dl = b.add(me, "Downloads", DIR, 0, 0, 0);
        b.add(dl, "setup.exe", 0, 50 << 20, 50 << 20, old);
        b.add(dl, "new-setup.msi", 0, 10 << 20, 10 << 20, NOW - DAY);
        b.add(dl, "photo.jpg", 0, 1 << 20, 1 << 20, old);
        let proj = b.add(me, "proj", DIR, 0, 0, 0);
        b.add(proj, "Cargo.toml", 0, 100, 4096, old);
        let target = b.add(proj, "target", DIR, 0, 0, 0);
        b.add(target, "CACHEDIR.TAG", 0, 177, 4096, old);
        b.add(target, "app.exe", 0, 2 << 30, 2 << 30, old);
        let web = b.add(me, "web", DIR, 0, 0, 0);
        b.add(web, "package.json", 0, 100, 4096, NOW);
        let nm = b.add(web, "node_modules", DIR, 0, 0, 0);
        b.add(nm, "x.js", 0, 1 << 20, 1 << 20, NOW); // recently used: not stale
        b.add(ROOT, "hiberfil.sys", tree::SYSTEM, 12 << 30, 12 << 30, NOW);
        b.add(me, "Win11.iso", 0, 6 << 30, 6 << 30, old);
        let t = b.finish(0);
        let places = Places {
            downloads: Some(PathBuf::from(r"C:\Users\me\Downloads")),
            windows: Some(PathBuf::from(r"C:\Windows")),
        };
        let s = suggestions(&t, &places, NOW);
        let ids: Vec<&str> = s.iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            [
                "hibernation",
                "disk-images",
                "rust-target",
                "old-installers"
            ]
        );
        assert_eq!(s[3].items.len(), 1, "only the old installer");
        assert!(matches!(
            s[0].advice,
            Advice::Setting {
                tweak: Some("hibernation"),
                ..
            }
        ));
    }

    #[test]
    fn within() {
        assert!(is_within(
            Path::new(r"C:\Users\Me\x"),
            Path::new(r"c:\users\me")
        ));
        assert!(!is_within(
            Path::new(r"C:\Users\Melissa"),
            Path::new(r"C:\Users\Me")
        ));
    }
}
