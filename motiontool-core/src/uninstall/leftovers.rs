//! What an app left behind after uninstalling: its install folder, folders
//! named after it in Program Files, ProgramData and AppData, Start menu and
//! desktop shortcuts pointing into it, its registry keys under Software, and
//! its Apps & features entry if that's still there.
//!
//! Matching is deliberately strict (whole folder names, the app's own name or
//! its install folder's name, never a folder another installed app lives in).
//! Everything is shown for review; only the clear-cut ones are ticked.
//! Files go to the Recycle Bin; registry keys are exported to a .reg backup
//! before they're deleted.

use std::path::{Path, PathBuf};

use super::App;
use crate::delete::{self, Mode, Target};
use crate::safety::{normalize, Guard};
use crate::system::{subkeys, Hive, System, WindowsSystem};
use crate::{cmd, format, Error, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Folder(PathBuf),
    Shortcut(PathBuf),
    Key { hive: Hive, key: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Leftover {
    pub what: What,
    pub bytes: u64,
    /// Why it's thought to belong to the app.
    pub reason: String,
    /// Ticked for review (clear-cut ones only).
    pub suggested: bool,
}

impl Leftover {
    pub fn label(&self) -> String {
        match &self.what {
            What::Folder(p) | What::Shortcut(p) => p.display().to_string(),
            What::Key { hive, key } => format!(r"{}\{key}", hive.short()),
        }
    }
}

/// Lower-case letters and digits only: "Brave-Browser" → "bravebrowser".
pub fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The app's name without version, edition or architecture:
/// "7-Zip 26.02 (x64)" → "7-Zip".
pub fn base_name(name: &str) -> String {
    let mut s = name.trim().to_string();
    // Bracketed bits: "(x64)", "(64-bit)", "(remove only)".
    while let (Some(a), Some(b)) = (s.rfind(['(', '[']), s.rfind([')', ']'])) {
        if b > a && b == s.len() - 1 {
            s.truncate(a);
            s = s.trim_end().trim_end_matches(['-', ',']).trim_end().to_string();
        } else {
            break;
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let mut keep = words.len();
    while keep > 1 {
        let w = words[keep - 1].to_lowercase();
        let w = w.trim_start_matches('v');
        let versionish = !w.is_empty() && w.chars().all(|c| c.is_ascii_digit() || c == '.') && w.chars().any(|c| c.is_ascii_digit());
        if versionish || ["x64", "x86", "64-bit", "32-bit", "amd64", "arm64", "version"].contains(&w) {
            keep -= 1;
        } else {
            break;
        }
    }
    words[..keep].join(" ")
}

/// "Valve Corporation" → "Valve".
pub fn base_publisher(p: &str) -> String {
    let mut s = p.trim().trim_end_matches('.').to_string();
    for suffix in [", Inc", " Inc", " LLC", " Ltd", " Limited", " Corporation", " Corp", " GmbH", " AB", " B.V", " S.A", " Co", " Pty"] {
        if s.to_lowercase().ends_with(&suffix.to_lowercase()) {
            s.truncate(s.len() - suffix.len());
            s = s.trim().trim_end_matches(',').to_string();
        }
    }
    s
}

/// Names (squashed) never treated as an app's own folder or key.
const GENERIC: [&str; 24] = [
    "microsoft", "windows", "commonfiles", "programs", "packages", "temp", "cache", "google", "intel", "nvidia", "nvidiacorporation", "amd",
    "classes", "policies", "wow6432node", "clients", "software", "system", "users", "default", "public", "app", "apps", "data",
];

pub struct Places {
    pub program_files: Vec<PathBuf>,
    pub program_data: PathBuf,
    pub app_data: Vec<PathBuf>,
    pub start_menus: Vec<PathBuf>,
    pub desktops: Vec<PathBuf>,
}

impl Places {
    pub fn system() -> Places {
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let profile = env("USERPROFILE").unwrap_or_default();
        let roaming = env("APPDATA").unwrap_or_else(|| profile.join(r"AppData\Roaming"));
        let pd = env("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let mut pf: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(|k| env(k)).collect();
        pf.dedup();
        Places {
            program_files: pf,
            app_data: vec![roaming.clone(), env("LOCALAPPDATA").unwrap_or_else(|| profile.join(r"AppData\Local")), profile.join(r"AppData\LocalLow")],
            start_menus: vec![roaming.join(r"Microsoft\Windows\Start Menu\Programs"), pd.join(r"Microsoft\Windows\Start Menu\Programs")],
            desktops: vec![profile.join("Desktop"), env("PUBLIC").map(|p| p.join("Desktop")).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\Desktop"))],
            program_data: pd,
        }
    }
}

/// The squashed names an app's folders and keys may carry.
fn names_for(app: &App) -> Vec<String> {
    let mut v = vec![squash(&base_name(&app.name))];
    if let Some(dir) = app.install_location.as_ref().and_then(|l| l.file_name()) {
        v.push(squash(&dir.to_string_lossy()));
    }
    v.retain(|n| n.chars().count() >= 4 && !GENERIC.contains(&n.as_str()));
    v.sort();
    v.dedup();
    v
}

fn children(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink())).map(|e| e.path()).collect()).unwrap_or_default()
}

fn name_of(p: &Path) -> String {
    squash(&p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
}

/// Finds leftovers of `app`. `others` are the install folders of every other
/// installed app: a folder holding one of them is never suggested.
pub fn find(app: &App, others: &[PathBuf], places: &Places, guard: &Guard, still_listed: bool) -> Vec<Leftover> {
    let names = names_for(app);
    let publisher = squash(&base_publisher(&app.publisher));
    let mut out: Vec<Leftover> = Vec::new();
    let others_n: Vec<String> = others.iter().filter_map(|p| normalize(p)).collect();
    let shared = |p: &Path| -> bool {
        let Some(n) = normalize(p) else { return true };
        others_n.iter().any(|o| o == &n || o.starts_with(&format!("{n}\\")) || n.starts_with(&format!("{o}\\")))
    };
    let add_folder = |p: PathBuf, reason: String, suggested: bool, out: &mut Vec<Leftover>| {
        if !p.is_dir() || shared(&p) || guard.check(&p, crate::safety::Intent::Automatic).is_err() {
            return;
        }
        if out.iter().any(|l| matches!(&l.what, What::Folder(q) if normalize(q) == normalize(&p))) {
            return;
        }
        let (bytes, _) = delete::measure(&p, &|| false);
        out.push(Leftover { what: What::Folder(p), bytes, reason, suggested });
    };

    // The install folder itself.
    if let Some(loc) = &app.install_location {
        if loc.components().count() >= 3 {
            add_folder(loc.clone(), "Its install folder".into(), true, &mut out);
        }
    }

    // Folders named after it, directly or under its publisher.
    let mut roots: Vec<(PathBuf, bool, &str)> = places.program_files.iter().map(|p| (p.clone(), true, "Program Files")).collect();
    roots.push((places.program_data.clone(), true, "ProgramData"));
    for a in &places.app_data {
        roots.push((a.clone(), false, "AppData"));
    }
    for (root, suggest, label) in &roots {
        for dir in children(root) {
            let n = name_of(&dir);
            if names.contains(&n) {
                let note = if *suggest { format!("Named after it, in {label}") } else { format!("Named after it, in {label}: may hold settings or saves") };
                add_folder(dir.clone(), note, *suggest, &mut out);
            } else if publisher.len() >= 3 && n == publisher && !GENERIC.contains(&n.as_str()) {
                for sub in children(&dir) {
                    if names.contains(&name_of(&sub)) {
                        let note = if *suggest { format!("Named after it, under its publisher in {label}") } else { format!("Named after it, under its publisher in {label}: may hold settings or saves") };
                        add_folder(sub, note, *suggest, &mut out);
                    }
                }
            }
        }
    }

    // Shortcuts into its folder, or named after it.
    let loc_n = app.install_location.as_ref().and_then(|l| normalize(l));
    for (root, recurse) in places.start_menus.iter().map(|p| (p, true)).chain(places.desktops.iter().map(|p| (p, false))) {
        for lnk in lnk_files(root, recurse) {
            let stem = squash(&lnk.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
            let target = shortcut_target(&lnk);
            let into_app = match (&target, &loc_n) {
                (Some(t), Some(l)) => normalize(t).is_some_and(|tn| tn == *l || tn.starts_with(&format!("{l}\\"))),
                _ => false,
            };
            let named = names.contains(&stem);
            let dead = target.as_ref().is_some_and(|t| !t.exists());
            if into_app || (named && (dead || target.is_none())) {
                let reason = if into_app { "Shortcut into its folder" } else { "Shortcut named after it, pointing nowhere" };
                if !out.iter().any(|l| l.what == What::Shortcut(lnk.clone())) {
                    out.push(Leftover { bytes: std::fs::metadata(&lnk).map(|m| m.len()).unwrap_or(0), what: What::Shortcut(lnk), reason: reason.into(), suggested: true });
                }
            }
        }
        // A Start menu folder named after it.
        if recurse {
            for dir in children(root) {
                if names.contains(&name_of(&dir)) {
                    add_folder(dir, "Its Start menu folder".into(), true, &mut out);
                }
            }
        }
    }

    // Registry keys under Software.
    let sys = WindowsSystem;
    let soft: [(Hive, &str, bool); 3] = [(Hive::CurrentUser, "Software", false), (Hive::LocalMachine, "SOFTWARE", true), (Hive::LocalMachine, r"SOFTWARE\WOW6432Node", true)];
    for (hive, base, suggest) in soft {
        for sub in subkeys(hive, base).unwrap_or_default() {
            let n = squash(&sub);
            if GENERIC.contains(&n.as_str()) {
                continue;
            }
            let why = if hive == Hive::CurrentUser { "Its settings in the registry" } else { "Its registry key" };
            if names.contains(&n) {
                out.push(Leftover { what: What::Key { hive, key: format!(r"{base}\{sub}") }, bytes: 0, reason: why.into(), suggested: suggest });
            } else if publisher.len() >= 3 && n == publisher {
                for s2 in subkeys(hive, &format!(r"{base}\{sub}")).unwrap_or_default() {
                    if names.contains(&squash(&s2)) {
                        out.push(Leftover { what: What::Key { hive, key: format!(r"{base}\{sub}\{s2}") }, bytes: 0, reason: format!("{why}, under its publisher"), suggested: suggest });
                    }
                }
            }
        }
    }
    // Its Apps & features entry, if the uninstaller left it.
    if still_listed {
        if let (Some(h), Some(k)) = (app.hive, &app.key) {
            if sys.key_exists(h, k).unwrap_or(false) {
                out.push(Leftover { what: What::Key { hive: h, key: k.clone() }, bytes: 0, reason: "Its Apps & features entry, still listed after uninstalling".into(), suggested: false });
            }
        }
    }
    // Nothing listed twice: drop items inside a folder that's already listed.
    let folders: Vec<String> = out.iter().filter_map(|l| if let What::Folder(p) = &l.what { normalize(p) } else { None }).collect();
    out.retain(|l| match &l.what {
        What::Folder(p) | What::Shortcut(p) => normalize(p).is_none_or(|n| !folders.iter().any(|f| n.starts_with(&format!("{f}\\")))),
        What::Key { .. } => true,
    });
    out
}

fn lnk_files(root: &Path, recurse: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() && !t.is_symlink() && recurse && depth < 3 => stack.push((p, depth + 1)),
                Ok(t) if t.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) => out.push(p),
                _ => {}
            }
        }
    }
    out
}

/// Where a .lnk points (None if it can't be read or isn't a file shortcut).
pub fn shortcut_target(lnk: &Path) -> Option<PathBuf> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(lnk.as_os_str()), STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
        (len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

/// What removing leftovers did.
#[derive(Clone, Debug, Default)]
pub struct Removed {
    pub files_bytes: u64,
    pub items: usize,
    pub keys: usize,
    pub backup: Option<PathBuf>,
    pub failed: Vec<String>,
    pub dry_run: bool,
}

/// Registry keys MotionTool will delete: an app's own key under Software or an
/// uninstall entry, never a hive's top keys.
pub fn key_allowed(key: &str) -> bool {
    let parts: Vec<String> = key.split('\\').filter(|p| !p.is_empty()).map(squash).collect();
    if parts.first().map(String::as_str) != Some("software") {
        return false;
    }
    let rest: Vec<&str> = parts[1..].iter().map(String::as_str).filter(|p| *p != "wow6432node").collect();
    match rest.as_slice() {
        [] => false,
        ["microsoft", "windows", "currentversion", "uninstall", _] => true,
        [first, ..] if ["microsoft", "classes", "policies", "clients"].contains(first) => false,
        [_] | [_, _] => !rest.iter().any(|p| GENERIC.contains(p)) || rest.len() == 2 && !GENERIC.contains(&rest[1]),
        _ => false,
    }
}

/// Files to the Recycle Bin; registry keys exported to one .reg backup, then deleted.
/// `backups` is the folder the .reg backup goes in.
pub fn remove(items: &[Leftover], guard: &Guard, backups: &Path, dry_run: bool, progress: &mut dyn FnMut(&str)) -> Result<Removed> {
    let mut r = Removed { dry_run, ..Default::default() };
    // Files and folders. Shortcuts you ticked count as picked by you (Desktop is a personal folder).
    let targets: Vec<Target> = items
        .iter()
        .filter_map(|l| match &l.what {
            What::Folder(p) => Some(Target::auto(p.clone())),
            What::Shortcut(p) => Some(Target::picked(p.clone())),
            What::Key { .. } => None,
        })
        .collect();
    if !targets.is_empty() {
        let plan = delete::plan(&targets, guard, Mode::Recycle, &|| false);
        r.failed.extend(plan.blocked.iter().map(|(p, e)| format!("{}: {e}", p.display())));
        let rep = delete::execute(&plan, guard, dry_run, &|| false, &mut |_, _, p| {
            if !p.as_os_str().is_empty() {
                progress(&format!("Recycling {}", p.display()));
            }
        });
        r.files_bytes = rep.bytes;
        r.items += rep.items_done;
        r.failed.extend(rep.failed.iter().chain(rep.blocked.iter()).map(|(p, e)| format!("{}: {e}", p.display())));
    }
    // Registry keys.
    let keys: Vec<(Hive, String)> = items.iter().filter_map(|l| if let What::Key { hive, key } = &l.what { Some((*hive, key.clone())) } else { None }).collect();
    if keys.is_empty() {
        return Ok(r);
    }
    for (_, k) in &keys {
        if !key_allowed(k) {
            return Err(Error::Other(format!("{k} isn't an app's own key; nothing was removed")));
        }
    }
    if dry_run {
        r.keys = keys.len();
        return Ok(r);
    }
    progress("Backing up registry keys…");
    let dir = backups.to_path_buf();
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let backup = dir.join(format!("leftovers-{stamp}.reg"));
    let mut combined = String::from("Windows Registry Editor Version 5.00\r\n");
    for (i, (hive, key)) in keys.iter().enumerate() {
        let tmp = dir.join(format!("part-{stamp}-{i}.reg"));
        let full = format!(r"{}\{key}", hive.short());
        let o = cmd::run("reg.exe", &["export", &full, &tmp.to_string_lossy(), "/y", "/reg:64"])?;
        if o.code != 0 {
            let _ = std::fs::remove_file(&tmp);
            r.failed.push(format!("{full}: couldn't back it up, so it was left alone"));
            continue;
        }
        // reg export writes UTF-16; merge into one file without the repeated header.
        let raw = std::fs::read(&tmp).unwrap_or_default();
        let _ = std::fs::remove_file(&tmp);
        let text = decode_utf16(&raw);
        combined.push_str(text.split_once("\r\n").map(|(_, rest)| rest).unwrap_or(&text));
        progress(&format!("Removing {full}"));
        let o = cmd::run("reg.exe", &["delete", &full, "/f", "/reg:64"])?;
        if o.code == 0 {
            r.keys += 1;
        } else {
            r.failed.push(format!("{full}: {}", o.stderr.trim()));
        }
    }
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(combined.encode_utf16().flat_map(|u| u.to_le_bytes()));
    std::fs::write(&backup, bytes)?;
    r.backup = Some(backup);
    tracing::info!("leftovers removed: {} items ({}), {} keys", r.items, format::bytes(r.files_bytes), r.keys);
    Ok(r)
}

fn decode_utf16(b: &[u8]) -> String {
    if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        let u: Vec<u16> = b[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(b).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::Locations;
    use crate::testutil::TempDir;

    #[test]
    fn names() {
        assert_eq!(base_name("7-Zip 26.02 (x64)"), "7-Zip");
        assert_eq!(base_name("Mozilla Firefox (x64 en-GB)"), "Mozilla Firefox");
        assert_eq!(base_name("Notepad++ (64-bit x64)"), "Notepad++");
        assert_eq!(base_name("Python 3.13.1 (64-bit)"), "Python");
        assert_eq!(base_name("VLC media player"), "VLC media player");
        assert_eq!(base_name("FL Studio 2026"), "FL Studio");
        assert_eq!(base_publisher("Valve Corporation"), "Valve");
        assert_eq!(base_publisher("Spotify AB"), "Spotify");
        assert_eq!(base_publisher("Discord Inc."), "Discord");
        assert_eq!(squash("Brave-Browser"), "bravebrowser");
    }

    #[test]
    fn registry_keys_allowed() {
        assert!(key_allowed(r"Software\Spotify"));
        assert!(key_allowed(r"SOFTWARE\WOW6432Node\Valve\Steam"));
        assert!(key_allowed(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\7-Zip"));
        assert!(!key_allowed(r"Software"));
        assert!(!key_allowed(r"SOFTWARE\Microsoft"));
        assert!(!key_allowed(r"SOFTWARE\Microsoft\Windows"));
        assert!(!key_allowed(r"SOFTWARE\Classes\Thing"));
        assert!(!key_allowed(r"SYSTEM\CurrentControlSet\Services\x"));
        assert!(!key_allowed(r"Software\Policies\Spotify"));
        assert!(!key_allowed(r"Software\Valve\Steam\Apps"));
    }

    fn fake_app(root: &Path) -> App {
        let mut a = super::super::parse_store(r#"{"n":"x","full":"x"}"#).remove(0);
        a.source = super::super::Source::Desktop;
        a.name = "Coolapp 2.1 (x64)".into();
        a.publisher = "Cool Software Ltd".into();
        a.install_location = Some(root.join(r"Program Files\Coolapp"));
        a.hive = None;
        a.key = None;
        a
    }

    #[test]
    fn finds_only_what_belongs_to_the_app() {
        let d = TempDir::new();
        let r = d.path();
        let mk = |p: &str| {
            std::fs::create_dir_all(r.join(p)).unwrap();
            std::fs::write(r.join(p).join("f.bin"), [1u8; 10]).unwrap();
        };
        mk(r"Program Files\Coolapp");
        mk(r"Program Files\Coolapp2");
        mk(r"Program Files\Cool Software\Coolapp");
        mk(r"Program Files\Cool Software\SharedThing");
        mk(r"ProgramData\coolapp");
        mk(r"Roaming\CoolApp");
        mk(r"Local\Other");
        mk(r"Local\Shared");
        let places = Places {
            program_files: vec![r.join("Program Files")],
            program_data: r.join("ProgramData"),
            app_data: vec![r.join("Roaming"), r.join("Local")],
            start_menus: vec![r.join("Start")],
            desktops: vec![],
        };
        let guard = Guard::new(&Locations { windows: r.join("Windows"), ..Default::default() });
        let app = fake_app(r);
        // Another app lives in Local\Shared and Program Files\Cool Software\SharedThing.
        let others = vec![r.join(r"Local\Shared")];
        let found = find(&app, &others, &places, &guard, false);
        let folders: Vec<(String, bool)> = found.iter().filter_map(|l| if let What::Folder(p) = &l.what { Some((p.strip_prefix(r).unwrap().display().to_string(), l.suggested)) } else { None }).collect();
        assert!(folders.contains(&(r"Program Files\Coolapp".into(), true)));
        assert!(folders.contains(&(r"Program Files\Cool Software\Coolapp".into(), true)));
        assert!(folders.contains(&(r"ProgramData\coolapp".into(), true)));
        assert!(folders.contains(&(r"Roaming\CoolApp".into(), false)), "AppData is shown but not ticked");
        assert!(!folders.iter().any(|(p, _)| p.contains("Coolapp2") || p.contains("Other") || p.contains("SharedThing")), "{folders:?}");
        assert_eq!(found.iter().find(|l| l.what == What::Folder(r.join(r"Program Files\Coolapp"))).unwrap().bytes, 10);

        // Shared vendor folder holding another app: never suggested.
        let others = vec![r.join(r"Program Files\Coolapp\plugin")];
        let found = find(&app, &others, &places, &guard, false);
        assert!(!found.iter().any(|l| l.what == What::Folder(r.join(r"Program Files\Coolapp"))));
    }

    #[test]
    fn removing_in_a_dry_run_changes_nothing() {
        let d = TempDir::new();
        let f = d.path().join("Leftover");
        std::fs::create_dir_all(&f).unwrap();
        std::fs::write(f.join("x"), "1").unwrap();
        let guard = Guard::new(&Locations { windows: d.path().join("Windows"), ..Default::default() });
        let items = vec![
            Leftover { what: What::Folder(f.clone()), bytes: 1, reason: String::new(), suggested: true },
            Leftover { what: What::Key { hive: Hive::CurrentUser, key: r"Software\MotionToolNoSuchApp".into() }, bytes: 0, reason: String::new(), suggested: true },
        ];
        let r = remove(&items, &guard, d.path(), true, &mut |_| {}).unwrap();
        assert_eq!((r.items, r.keys), (1, 1));
        assert!(f.exists());
        let bad = vec![Leftover { what: What::Key { hive: Hive::LocalMachine, key: r"SOFTWARE\Microsoft".into() }, bytes: 0, reason: String::new(), suggested: true }];
        assert!(remove(&bad, &guard, d.path(), true, &mut |_| {}).is_err());
    }

    #[test]
    fn registry_removal_backs_up_first() {
        // A real key under MotionTool's own test area: exported, then deleted.
        let sys = WindowsSystem;
        let key = format!(r"Software\MotionToolLeftoverTest{}", std::process::id());
        sys.set_value(Hive::CurrentUser, &format!(r"{key}\Sub"), "v", &crate::system::RegValue::Sz("keep me".into())).unwrap();
        let d = TempDir::new();
        let guard = Guard::new(&Locations { windows: d.path().join("Windows"), ..Default::default() });
        let items = vec![Leftover { what: What::Key { hive: Hive::CurrentUser, key: key.clone() }, bytes: 0, reason: String::new(), suggested: true }];
        let r = remove(&items, &guard, &d.path().join("backups"), false, &mut |_| {}).unwrap();
        assert_eq!(r.keys, 1, "{:?}", r.failed);
        assert!(!sys.key_exists(Hive::CurrentUser, &key).unwrap());
        let backup = std::fs::read(r.backup.unwrap()).unwrap();
        let text = decode_utf16(&backup);
        assert!(text.starts_with("Windows Registry Editor Version 5.00"));
        assert!(text.contains("keep me") && text.contains(&key));
    }
}
