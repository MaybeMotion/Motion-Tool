//! Preview, then delete: to the Recycle Bin by default, permanently only when
//! asked. Every path passes the [`Guard`](crate::safety::Guard) when planned
//! and again right before it's deleted.
//!
//! Folder sizes are measured without following junctions or symbolic links,
//! and permanent deletion removes a link itself, never what it points at.

use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::safety::{Guard, Intent};
use crate::{format, Error, Result};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Recoverable from the Recycle Bin (space is freed when the bin is emptied).
    Recycle,
    /// Gone for good.
    Permanent,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub path: PathBuf,
    pub intent: Intent,
}

impl Target {
    pub fn auto(p: impl Into<PathBuf>) -> Self {
        Target {
            path: p.into(),
            intent: Intent::Automatic,
        }
    }
    pub fn picked(p: impl Into<PathBuf>) -> Self {
        Target {
            path: p.into(),
            intent: Intent::ExplicitFile,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlanItem {
    pub path: PathBuf,
    pub intent: Intent,
    pub bytes: u64,
    pub files: u64,
    pub is_dir: bool,
}

/// What a deletion will do, shown before anything happens.
#[derive(Clone, Debug)]
pub struct Plan {
    pub mode: Mode,
    pub items: Vec<PlanItem>,
    /// Refused, with the reason.
    pub blocked: Vec<(PathBuf, String)>,
    /// Already gone.
    pub missing: Vec<PathBuf>,
}

impl Plan {
    pub fn total_bytes(&self) -> u64 {
        self.items.iter().map(|i| i.bytes).sum()
    }
    pub fn total_files(&self) -> u64 {
        self.items.iter().map(|i| i.files).sum()
    }
    /// "Moves 1,204 files (3.2 GB) to the Recycle Bin".
    pub fn summary(&self) -> String {
        let what = format!(
            "{} ({})",
            format::count(self.total_files() as usize, "file", "files"),
            format::bytes(self.total_bytes())
        );
        match self.mode {
            Mode::Recycle => format!("Moves {what} to the Recycle Bin"),
            Mode::Permanent => format!("Permanently deletes {what}"),
        }
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub dry_run: bool,
    pub items_done: usize,
    pub files: u64,
    pub bytes: u64,
    pub failed: Vec<(PathBuf, String)>,
    pub blocked: Vec<(PathBuf, String)>,
    pub cancelled: bool,
}

fn is_link(m: &std::fs::Metadata) -> bool {
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Size and file count of a path, not following links. Stops early if `cancel` says so.
pub fn measure(path: &Path, cancel: &dyn Fn() -> bool) -> (u64, u64) {
    let Ok(m) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if !m.is_dir() || is_link(&m) {
        return (if is_link(&m) { 0 } else { m.len() }, 1);
    }
    let (mut bytes, mut files) = (0, 0);
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel() {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() && !is_link(&m) {
                stack.push(e.path());
            } else {
                files += 1;
                if !is_link(&m) {
                    bytes += m.len();
                }
            }
        }
    }
    (bytes, files)
}

/// Checks and measures everything, deleting nothing.
pub fn plan(targets: &[Target], guard: &Guard, mode: Mode, cancel: &dyn Fn() -> bool) -> Plan {
    let mut p = Plan {
        mode,
        items: Vec::new(),
        blocked: Vec::new(),
        missing: Vec::new(),
    };
    for t in targets {
        if cancel() {
            break;
        }
        if let Err(reason) = guard.check(&t.path, t.intent) {
            p.blocked.push((t.path.clone(), reason));
            continue;
        }
        let Ok(m) = std::fs::symlink_metadata(&t.path) else {
            p.missing.push(t.path.clone());
            continue;
        };
        let (bytes, files) = measure(&t.path, cancel);
        p.items.push(PlanItem {
            path: t.path.clone(),
            intent: t.intent,
            bytes,
            files,
            is_dir: m.is_dir() && !is_link(&m),
        });
    }
    p
}

/// Carries out a plan. `progress(done, total, current)` is called per item.
pub fn execute(
    plan: &Plan,
    guard: &Guard,
    dry_run: bool,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(usize, usize, &Path),
) -> Report {
    let mut r = Report {
        dry_run,
        ..Default::default()
    };
    let total = plan.items.len();
    for (i, item) in plan.items.iter().enumerate() {
        if cancel() {
            r.cancelled = true;
            break;
        }
        progress(i, total, &item.path);
        // Checked again: the plan may be old, or edited.
        if let Err(reason) = guard.check(&item.path, item.intent) {
            r.blocked.push((item.path.clone(), reason));
            continue;
        }
        if dry_run {
            r.items_done += 1;
            r.files += item.files;
            r.bytes += item.bytes;
            continue;
        }
        let result = match plan.mode {
            Mode::Recycle => recycle(&item.path).map(|_| (item.files, item.bytes)),
            Mode::Permanent => {
                let mut fails = Vec::new();
                let done = delete_tree(&item.path, cancel, &mut fails);
                r.failed.extend(fails);
                Ok(done)
            }
        };
        match result {
            Ok((f, b)) => {
                r.items_done += 1;
                r.files += f;
                r.bytes += b;
            }
            Err(e) => r.failed.push((item.path.clone(), e.to_string())),
        }
    }
    progress(total, total, Path::new(""));
    tracing::info!(
        "delete ({:?}{}): {} items, {} files, {} bytes, {} failed, {} blocked",
        plan.mode,
        if dry_run { ", dry run" } else { "" },
        r.items_done,
        r.files,
        r.bytes,
        r.failed.len(),
        r.blocked.len()
    );
    r
}

/// Deletes a file or folder permanently, skipping what can't be deleted
/// (files in use) and carrying on. Links are removed, not followed.
/// Returns (files, bytes) actually deleted.
fn delete_tree(
    path: &Path,
    cancel: &dyn Fn() -> bool,
    fails: &mut Vec<(PathBuf, String)>,
) -> (u64, u64) {
    let Ok(m) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    let mut note = |p: &Path, e: std::io::Error| fails.push((p.to_path_buf(), e.to_string()));
    if !m.is_dir() || is_link(&m) {
        let res = if m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            std::fs::remove_dir(path)
        } else {
            remove_file_forced(path)
        };
        return match res {
            Ok(()) => (1, if is_link(&m) { 0 } else { m.len() }),
            Err(e) => {
                note(path, e);
                (0, 0)
            }
        };
    }
    let (mut files, mut bytes) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            if cancel() {
                return (files, bytes);
            }
            let (f, b) = delete_tree(&e.path(), cancel, fails);
            files += f;
            bytes += b;
        }
    }
    if let Err(e) = std::fs::remove_dir(path) {
        // Not empty because something inside was in use: already noted.
        if e.raw_os_error() != Some(145) {
            fails.push((path.to_path_buf(), e.to_string()));
        }
    }
    (files, bytes)
}

fn remove_file_forced(p: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            // Read-only files: clear the flag and try once more.
            let mut perm = std::fs::metadata(p)?.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            std::fs::set_permissions(p, perm)?;
            std::fs::remove_file(p)
        }
        other => other,
    }
}

/// Sends one path to the Recycle Bin. If it can't be recycled (too big for
/// the bin, or a drive without one), Windows asks before deleting it for good.
pub fn recycle(path: &Path) -> Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
    };
    let mut from: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    from.extend([0, 0]); // double-NUL-terminated list
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_SILENT
            | FOF_NOERRORUI
            | FOF_WANTNUKEWARNING)
            .0 as u16,
        ..Default::default()
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted.as_bool() {
        return Err(Error::Cancelled);
    }
    if rc != 0 {
        return Err(Error::Other(format!(
            "couldn't move to the Recycle Bin (code {rc})"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::Locations;
    use crate::testutil::TempDir;

    fn guard_for(dir: &Path) -> Guard {
        // A fake layout where the temp dir's "Windows" and "Documents" are protected.
        Guard::new(&Locations {
            windows: dir.join("Windows"),
            personal: vec![dir.join("Documents")],
            users: dir.join("Users"),
            ..Default::default()
        })
    }

    fn write(p: &Path, bytes: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![7u8; bytes]).unwrap();
    }

    const NO: &dyn Fn() -> bool = &|| false;

    #[test]
    fn plans_measure_and_block() {
        let d = TempDir::new();
        let root = d.path();
        write(&root.join(r"cache\a.bin"), 1000);
        write(&root.join(r"cache\sub\b.bin"), 24);
        write(&root.join(r"Windows\System32\x.dll"), 10);
        write(&root.join(r"Documents\cv.docx"), 5);
        let g = guard_for(root);
        let p = plan(
            &[
                Target::auto(root.join("cache")),
                Target::auto(root.join(r"Windows\System32\x.dll")),
                Target::auto(root.join(r"Documents\cv.docx")),
                Target::auto(root.join("gone")),
            ],
            &g,
            Mode::Permanent,
            NO,
        );
        assert_eq!(p.items.len(), 1);
        assert_eq!((p.total_bytes(), p.total_files()), (1024, 2));
        assert_eq!(p.blocked.len(), 2);
        assert_eq!(p.missing.len(), 1);
        assert_eq!(p.summary(), "Permanently deletes 2 files (1.0 KB)");
    }

    #[test]
    fn dry_run_deletes_nothing() {
        let d = TempDir::new();
        write(&d.path().join(r"c\a"), 50);
        let g = guard_for(d.path());
        let p = plan(&[Target::auto(d.path().join("c"))], &g, Mode::Permanent, NO);
        let r = execute(&p, &g, true, NO, &mut |_, _, _| {});
        assert_eq!((r.items_done, r.bytes), (1, 50));
        assert!(d.path().join(r"c\a").exists());
    }

    #[test]
    fn permanent_delete_frees_exactly_what_it_says() {
        let d = TempDir::new();
        write(&d.path().join(r"c\a"), 50);
        write(&d.path().join(r"c\deep\er\b"), 70);
        let ro = d.path().join(r"c\readonly");
        write(&ro, 5);
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm).unwrap();
        let g = guard_for(d.path());
        let p = plan(&[Target::auto(d.path().join("c"))], &g, Mode::Permanent, NO);
        let r = execute(&p, &g, false, NO, &mut |_, _, _| {});
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!((r.files, r.bytes), (3, 125));
        assert!(!d.path().join("c").exists());
    }

    #[test]
    fn execute_rechecks_the_guard() {
        // A plan edited (or made stale) to include a protected file is refused.
        let d = TempDir::new();
        let bad = d.path().join(r"Windows\System32\keep.dll");
        write(&bad, 10);
        let g = guard_for(d.path());
        let p = Plan {
            mode: Mode::Permanent,
            items: vec![PlanItem {
                path: bad.clone(),
                intent: Intent::ExplicitFile,
                bytes: 10,
                files: 1,
                is_dir: false,
            }],
            blocked: vec![],
            missing: vec![],
        };
        let r = execute(&p, &g, false, NO, &mut |_, _, _| {});
        assert_eq!(r.blocked.len(), 1);
        assert!(bad.exists());
    }

    #[test]
    fn links_are_removed_not_followed() {
        // A junction inside the folder being deleted points at precious data.
        let d = TempDir::new();
        let precious = d.path().join(r"precious\data.txt");
        write(&precious, 9);
        write(&d.path().join(r"cache\x"), 1);
        let link = d.path().join(r"cache\link");
        let ok = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &d.path().join("precious").to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("couldn't make a junction here; skipping");
            return;
        }
        let g = guard_for(d.path());
        let p = plan(
            &[Target::auto(d.path().join("cache"))],
            &g,
            Mode::Permanent,
            NO,
        );
        assert_eq!(p.total_bytes(), 1, "the junction's target isn't counted");
        let r = execute(&p, &g, false, NO, &mut |_, _, _| {});
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert!(precious.exists(), "the junction's target must survive");
        assert!(!d.path().join("cache").exists());
    }

    #[test]
    fn junction_into_protected_place_is_blocked() {
        let d = TempDir::new();
        write(&d.path().join(r"Windows\System32\k.dll"), 3);
        let link = d.path().join("innocent");
        let ok = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &d.path().join(r"Windows\System32").to_string_lossy(),
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            return;
        }
        let g = guard_for(d.path());
        assert!(g.check(&link.join("k.dll"), Intent::ExplicitFile).is_err());
    }
}
