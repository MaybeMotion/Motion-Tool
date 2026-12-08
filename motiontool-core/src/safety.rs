//! Paths MotionTool must never touch.
//!
//! Every deletion (cleaner, Space Explorer, uninstaller leftovers) asks the
//! [`Guard`] first, at planning time and again right before deleting.
//!
//! * **Never**: drive roots; System32, SysWOW64, WinSxS and the rest of the
//!   Windows folder (except a short list of caches the cleaner empties);
//!   boot/recovery folders; pagefile/hiberfil/swapfile (they're explained and
//!   linked to their settings instead).
//! * **Not the folder itself** (its contents are fine): Program Files,
//!   ProgramData, Users, your profile, AppData, OneDrive.
//! * **Only files you pick yourself**: Documents, Desktop, Pictures, Videos,
//!   Music. Nothing automatic ever deletes in these, and folders there can't be
//!   deleted at all.
//!
//! Paths are compared after resolving `.`/`..`, case-insensitively and by
//! whole components (`C:\Windows2` is not inside `C:\Windows`). Existing paths
//! are also checked after resolving links, so a junction in Temp pointing at
//! System32 is caught.

use std::path::{Component, Path, PathBuf, Prefix};

/// Why a path is being deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    /// Picked by MotionTool (cleaner rules, suggestions, leftovers).
    Automatic,
    /// You selected exactly this file yourself.
    ExplicitFile,
}

/// The folders the rules are built from (real ones from [`Locations::system`]).
#[derive(Clone, Debug, Default)]
pub struct Locations {
    pub windows: PathBuf,
    pub system_drive: PathBuf,
    pub program_files: Vec<PathBuf>,
    pub program_data: PathBuf,
    pub users: PathBuf,
    pub profile: PathBuf,
    pub app_data: Vec<PathBuf>,
    pub one_drive: Vec<PathBuf>,
    /// Documents, Desktop, Pictures, Videos, Music.
    pub personal: Vec<PathBuf>,
}

impl Locations {
    pub fn system() -> Locations {
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let windows = env("WINDIR")
            .or_else(|| env("SystemRoot"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let system_drive = PathBuf::from(format!(
            "{}\\",
            std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())
        ));
        let profile = env("USERPROFILE").unwrap_or_else(|| system_drive.join("Users"));
        let mut personal = known::personal_folders();
        // Fallbacks in case the shell lookup fails.
        for f in ["Documents", "Desktop", "Pictures", "Videos", "Music"] {
            personal.push(profile.join(f));
        }
        let mut one_drive: Vec<PathBuf> = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
            .iter()
            .filter_map(|k| env(k))
            .collect();
        one_drive.push(profile.join("OneDrive"));
        Locations {
            program_files: ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                .iter()
                .filter_map(|k| env(k))
                .collect(),
            program_data: env("ProgramData").unwrap_or_else(|| system_drive.join("ProgramData")),
            users: profile
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| system_drive.join("Users")),
            app_data: ["APPDATA", "LOCALAPPDATA"]
                .iter()
                .filter_map(|k| env(k))
                .chain([profile.join(r"AppData\LocalLow"), profile.join("AppData")])
                .collect(),
            windows,
            system_drive,
            profile,
            one_drive,
            personal,
        }
    }
}

/// Caches inside the Windows folder the cleaner may empty (their contents only).
const WINDOWS_CLEANABLE: [&str; 6] = [
    "Temp",
    r"SoftwareDistribution\Download",
    "Minidump",
    "LiveKernelReports",
    r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache",
    r"Downloaded Program Files",
];

/// Files at a drive's root that are never deleted directly.
const ROOT_SYSTEM_FILES: [&str; 6] = [
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
    "bootmgr",
    "BOOTNXT",
    "DumpStack.log.tmp",
];
/// Folders at a drive's root that are never touched.
const ROOT_SYSTEM_DIRS: [&str; 6] = [
    "System Volume Information",
    "$Recycle.Bin",
    "Recovery",
    "Boot",
    "EFI",
    "$WinREAgent",
];

pub struct Guard {
    windows: String,
    windows_allowed: Vec<String>,
    windows_files_allowed: Vec<String>,
    exact: Vec<String>,
    personal: Vec<String>,
}

/// Lower-case, backslashes, `.`/`..` resolved, no `\\?\`, no trailing `\`.
/// None if the path isn't a full path.
pub fn normalize(p: &Path) -> Option<String> {
    let mut prefix = None;
    let mut parts: Vec<String> = Vec::new();
    let mut rooted = false;
    for c in p.components() {
        match c {
            Component::Prefix(px) => {
                prefix = Some(match px.kind() {
                    Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                        format!("{}:", (d as char).to_ascii_lowercase())
                    }
                    Prefix::UNC(s, h) | Prefix::VerbatimUNC(s, h) => {
                        format!(r"\\{}\{}", s.to_string_lossy(), h.to_string_lossy()).to_lowercase()
                    }
                    _ => return None,
                })
            }
            Component::RootDir => rooted = true,
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(s) => {
                let part = s
                    .to_string_lossy()
                    .trim_end_matches(['.', ' '])
                    .to_lowercase();
                if !part.is_empty() {
                    parts.push(part);
                }
            }
        }
    }
    let prefix = prefix?;
    if !rooted {
        return None;
    }
    let mut out = prefix;
    for p in parts {
        out.push('\\');
        out.push_str(&p);
    }
    Some(out)
}

/// `child` is `parent` or inside it (both normalised).
fn within(child: &str, parent: &str) -> bool {
    child == parent
        || (child.starts_with(parent) && child.as_bytes().get(parent.len()) == Some(&b'\\'))
}

fn is_drive_root(n: &str) -> bool {
    (n.len() == 2 && n.ends_with(':')) || (n.starts_with(r"\\") && n.matches('\\').count() <= 3)
}

impl Guard {
    pub fn new(loc: &Locations) -> Guard {
        let n = |p: &Path| normalize(p);
        let windows = n(&loc.windows).unwrap_or_else(|| r"c:\windows".into());
        let mut exact: Vec<String> = Vec::new();
        exact.extend(loc.program_files.iter().filter_map(|p| n(p)));
        exact.extend(
            [&loc.program_data, &loc.users, &loc.profile]
                .iter()
                .filter_map(|p| n(p)),
        );
        exact.extend(loc.app_data.iter().filter_map(|p| n(p)));
        exact.extend(loc.one_drive.iter().filter_map(|p| n(p)));
        if let Some(u) = n(&loc.users) {
            exact.push(format!(r"{u}\public"));
            exact.push(format!(r"{u}\default"));
        }
        Guard {
            windows_allowed: WINDOWS_CLEANABLE
                .iter()
                .map(|s| format!(r"{windows}\{}", s.to_lowercase()))
                .collect(),
            windows_files_allowed: vec![format!(r"{windows}\memory.dmp")],
            windows,
            exact,
            personal: loc.personal.iter().filter_map(|p| n(p)).collect(),
        }
    }

    /// The guard for this PC.
    pub fn system() -> Guard {
        Guard::new(&Locations::system())
    }

    /// Ok, or the reason it's blocked.
    pub fn check(&self, path: &Path, intent: Intent) -> Result<(), String> {
        let n = normalize(path).ok_or_else(|| "not a full path".to_string())?;
        self.check_normalized(&n, path, intent)?;
        // Also check where it really leads (junctions, symlinks, 8.3 names).
        if let Ok(real) = std::fs::canonicalize(path) {
            if let Some(rn) = normalize(&real) {
                if rn != n {
                    self.check_normalized(&rn, path, intent)
                        .map_err(|e| format!("it links to a protected place ({e})"))?;
                }
            }
        }
        Ok(())
    }

    fn check_normalized(&self, n: &str, original: &Path, intent: Intent) -> Result<(), String> {
        if is_drive_root(n) {
            return Err("a whole drive".into());
        }
        // Things at a drive's root.
        let mut comps = n.split('\\');
        let first_below_root = if n.starts_with(r"\\") {
            comps.nth(4)
        } else {
            comps.nth(1)
        };
        let depth = n.matches('\\').count() - if n.starts_with(r"\\") { 3 } else { 0 };
        if let Some(top) = first_below_root {
            if ROOT_SYSTEM_DIRS.iter().any(|d| d.eq_ignore_ascii_case(top)) {
                return Err(format!("Windows system folder ({top})"));
            }
            if depth == 1
                && ROOT_SYSTEM_FILES
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(top))
            {
                return Err(format!(
                    "{top} is managed by Windows; change it in its settings instead"
                ));
            }
        }
        if within(n, &self.windows) {
            let cleanable = self.windows_allowed.iter().any(|a| within(n, a) && n != a)
                || self.windows_files_allowed.iter().any(|f| f == n);
            if !cleanable {
                return Err("inside the Windows folder".into());
            }
        }
        if self.exact.iter().any(|e| e == n) {
            return Err(
                "a system or profile folder (its contents can be cleaned, not the folder)".into(),
            );
        }
        if let Some(p) = self.personal.iter().find(|p| within(n, p)) {
            // Build output in a project folder (Rust `target`, `node_modules`):
            // the tools recreate it, so it may go like any cache.
            if n != p && build_output_at_or_above(original, p) {
                return Ok(());
            }
            let is_dir = std::fs::symlink_metadata(original)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            let name = p.rsplit('\\').next().unwrap_or("personal");
            if n == p || is_dir {
                return Err(format!("a folder in your {name}"));
            }
            if intent != Intent::ExplicitFile {
                return Err(format!("in your {name}: only files you select yourself"));
            }
        }
        Ok(())
    }
}

/// `dir` is a project's build output: a `target` folder next to a
/// `Cargo.toml`, or a `node_modules` folder next to a `package.json`.
pub fn is_build_output(dir: &Path) -> bool {
    let Some(name) = dir.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
        return false;
    };
    let Some(parent) = dir.parent() else { return false };
    let marker = match name.as_str() {
        "target" => "Cargo.toml",
        "node_modules" => "package.json",
        _ => return false,
    };
    parent.join(marker).is_file()
        && std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
}

/// The path or a folder above it (below `stop`, normalised) is build output.
fn build_output_at_or_above(path: &Path, stop: &str) -> bool {
    let mut cur = Some(path);
    while let Some(p) = cur {
        match normalize(p) {
            Some(n) if within(&n, stop) && n != stop => {
                if is_build_output(p) {
                    return true;
                }
            }
            _ => return false,
        }
        cur = p.parent();
    }
    false
}

mod known {
    use std::path::PathBuf;
    use windows::core::GUID;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos,
        SHGetKnownFolderPath, KF_FLAG_DEFAULT,
    };

    fn get(id: &GUID) -> Option<PathBuf> {
        unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s.map(PathBuf::from)
        }
    }

    pub fn personal_folders() -> Vec<PathBuf> {
        [
            FOLDERID_Documents,
            FOLDERID_Desktop,
            FOLDERID_Pictures,
            FOLDERID_Videos,
            FOLDERID_Music,
        ]
        .iter()
        .filter_map(get)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        let p = PathBuf::from;
        Guard::new(&Locations {
            windows: p(r"C:\Windows"),
            system_drive: p(r"C:\"),
            program_files: vec![p(r"C:\Program Files"), p(r"C:\Program Files (x86)")],
            program_data: p(r"C:\ProgramData"),
            users: p(r"C:\Users"),
            profile: p(r"C:\Users\Sam"),
            app_data: vec![
                p(r"C:\Users\Sam\AppData\Roaming"),
                p(r"C:\Users\Sam\AppData\Local"),
                p(r"C:\Users\Sam\AppData"),
            ],
            one_drive: vec![p(r"C:\Users\Sam\OneDrive")],
            personal: ["Documents", "Desktop", "Pictures", "Videos", "Music"]
                .iter()
                .map(|f| PathBuf::from(format!(r"C:\Users\Sam\{f}")))
                .collect(),
        })
    }

    fn blocked(path: &str) -> bool {
        guard().check(Path::new(path), Intent::Automatic).is_err()
    }

    #[test]
    fn normalising() {
        assert_eq!(
            normalize(Path::new(r"C:\Windows\.\Temp\..\System32\")).as_deref(),
            Some(r"c:\windows\system32")
        );
        assert_eq!(
            normalize(Path::new(r"\\?\C:\WINDOWS")).as_deref(),
            Some(r"c:\windows")
        );
        assert_eq!(
            normalize(Path::new(r"C:\Windows.\ ")).as_deref(),
            Some(r"c:\windows"),
            "trailing dots/spaces are ignored by Windows"
        );
        assert_eq!(normalize(Path::new(r"relative\path")), None);
        assert_eq!(normalize(Path::new(r"C:no-root")), None);
    }

    #[test]
    fn windows_and_system_are_never_touched() {
        for p in [
            r"C:\",
            r"D:\",
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Windows\System32\drivers\etc\hosts",
            r"c:\WINDOWS\winsxs\x",
            r"C:\Windows\SysWOW64",
            r"C:\Windows\Temp\..\System32\kernel32.dll",
            r"\\?\C:\Windows\System32",
            r"C:\Windows\SoftwareDistribution",
            r"C:\Windows\SoftwareDistribution\Download",
            r"C:\Windows\Temp",
            r"C:\pagefile.sys",
            r"C:\hiberfil.sys",
            r"D:\pagefile.sys",
            r"C:\System Volume Information\x",
            r"C:\$Recycle.Bin",
            r"C:\Recovery",
        ] {
            assert!(blocked(p), "{p} must be blocked");
        }
    }

    #[test]
    fn caches_inside_windows_are_cleanable() {
        for p in [
            r"C:\Windows\Temp\abc.tmp",
            r"C:\Windows\SoftwareDistribution\Download\x\y.cab",
            r"C:\Windows\Minidump\1.dmp",
            r"C:\Windows\MEMORY.DMP",
        ] {
            assert!(!blocked(p), "{p} should be allowed");
        }
        assert!(!blocked(r"C:\Windows2\x"), "whole components only");
        assert!(!blocked(r"C:\Windows.old\x"));
    }

    #[test]
    fn profile_folders_themselves_are_kept() {
        for p in [
            r"C:\Program Files",
            r"C:\Users",
            r"C:\Users\Sam",
            r"C:\Users\Sam\AppData\Local",
            r"C:\ProgramData",
            r"C:\Users\Public",
            r"C:\Users\Sam\OneDrive",
        ] {
            assert!(blocked(p), "{p} must be blocked");
        }
        for p in [
            r"C:\Program Files\OldApp",
            r"C:\Users\Sam\AppData\Local\Temp\x",
            r"C:\Users\Sam\Downloads\setup.exe",
            r"C:\ProgramData\Vendor\cache",
        ] {
            assert!(!blocked(p), "{p} should be allowed");
        }
    }

    #[test]
    fn personal_folders_need_an_explicit_file() {
        let g = guard();
        let doc = Path::new(r"C:\Users\Sam\Documents\big.iso");
        assert!(g.check(doc, Intent::Automatic).is_err());
        assert!(g.check(doc, Intent::ExplicitFile).is_ok());
        assert!(g
            .check(Path::new(r"C:\Users\Sam\Documents"), Intent::ExplicitFile)
            .is_err());
        assert!(g
            .check(
                Path::new(r"C:\Users\Sam\Desktop\..\Desktop\a.txt"),
                Intent::Automatic
            )
            .is_err());
        assert!(g
            .check(
                Path::new(r"C:\Users\Sam\Documents2\a.txt"),
                Intent::Automatic
            )
            .is_ok());
    }

    #[test]
    fn build_output_in_personal_folders_is_allowed() {
        let d = crate::testutil::TempDir::new();
        let docs = d.path().join("Documents");
        let proj = docs.join("proj");
        std::fs::create_dir_all(proj.join(r"target\debug")).unwrap();
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(docs.join(r"other\target")).unwrap();
        std::fs::write(proj.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(proj.join(r"target\debug\x.exe"), "x").unwrap();
        let g = Guard::new(&Locations {
            windows: d.path().join("Windows"),
            personal: vec![docs.clone()],
            ..Default::default()
        });
        assert!(g.check(&proj.join("target"), Intent::Automatic).is_ok());
        assert!(g.check(&proj.join(r"target\debug\x.exe"), Intent::Automatic).is_ok());
        assert!(g.check(&proj.join("src"), Intent::ExplicitFile).is_err(), "the project itself stays protected");
        assert!(g.check(&docs.join(r"other\target"), Intent::Automatic).is_err(), "no Cargo.toml: just a folder called target");
        assert!(g.check(&proj, Intent::ExplicitFile).is_err());
    }

    #[test]
    fn real_folders_that_exist_are_checked_too() {
        // On this machine, the real Windows folder is blocked whatever the casing.
        let g = Guard::system();
        let win = std::env::var("WINDIR").unwrap();
        assert!(g
            .check(Path::new(&win.to_uppercase()), Intent::ExplicitFile)
            .is_err());
        assert!(g
            .check(
                &Path::new(&win).join("System32").join("notepad.exe"),
                Intent::ExplicitFile
            )
            .is_err());
    }
}
