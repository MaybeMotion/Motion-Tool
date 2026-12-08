//! App Uninstaller: every installed app from the three "Apps & features"
//! registry keys (64-bit, 32-bit and per-user) plus Store apps, with real
//! size, install date, last used and the winget id when winget knows it.
//!
//! * [`run`]       – uninstalling through the app's own uninstaller (quiet in batch mode).
//! * [`leftovers`] – folders, shortcuts and registry keys an app left behind, for review.

pub mod leftovers;
pub mod run;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rayon::prelude::*;
use serde::Deserialize;

use crate::safety::{Guard, Intent};
use crate::system::{key_written, subkeys, Hive, RegValue, System, WindowsSystem};
use crate::{cmd, Result};

pub const UNINSTALL_KEYS: [(Hive, &str, &str); 3] = [
    (Hive::LocalMachine, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", "64-bit"),
    (Hive::LocalMachine, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall", "32-bit"),
    (Hive::CurrentUser, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", "your account"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// A desktop program from the registry.
    Desktop,
    /// A Microsoft Store (MSIX/AppX) app.
    Store,
}

/// What made the installer, which decides how to run it quietly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installer {
    Msi,
    Inno,
    Nsis,
    Store,
    Other,
}

impl Installer {
    pub fn label(self) -> &'static str {
        match self {
            Installer::Msi => "Windows Installer",
            Installer::Inno => "Inno Setup",
            Installer::Nsis => "NSIS",
            Installer::Store => "Store app",
            Installer::Other => "Own uninstaller",
        }
    }
}

#[derive(Clone, Debug)]
pub struct App {
    /// Stable id: the registry key (`HKLM\…\Uninstall\Name`) or `store:PackageFullName`.
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub source: Source,
    /// Where it's registered (None for Store apps).
    pub hive: Option<Hive>,
    pub key: Option<String>,
    pub install_location: Option<PathBuf>,
    pub installed: Option<SystemTime>,
    /// EstimatedSize from the registry (often missing or stale).
    pub reported_size: Option<u64>,
    /// Measured size of the install folder.
    pub size: Option<u64>,
    /// From Prefetch (admin only).
    pub last_used: Option<SystemTime>,
    pub uninstall: Option<String>,
    pub quiet_uninstall: Option<String>,
    /// MSI product code (`{GUID}`).
    pub msi_product: Option<String>,
    pub package_full_name: Option<String>,
    pub installer: Installer,
    pub winget_id: Option<String>,
    /// The exe shown as its icon (DisplayIcon).
    pub icon: Option<PathBuf>,
    /// The app's main exe names, lower case (for last used).
    pub exes: Vec<String>,
    /// NoRemove, or no uninstaller at all.
    pub cannot_remove: bool,
}

impl App {
    /// The best size we have: measured, else what the installer reported.
    pub fn best_size(&self) -> Option<u64> {
        self.size.or(self.reported_size)
    }
    pub fn can_be_quiet(&self) -> bool {
        self.quiet_uninstall.is_some() || matches!(self.installer, Installer::Msi | Installer::Inno | Installer::Nsis | Installer::Store)
    }
}

fn text(sys: &WindowsSystem, hive: Hive, key: &str, name: &str) -> Option<String> {
    match sys.get_value(hive, key, name) {
        Ok(Some(RegValue::Sz(s) | RegValue::ExpandSz(s))) => {
            let s = s.trim().trim_matches('\0').to_string();
            (!s.is_empty()).then_some(s)
        }
        _ => None,
    }
}

fn dword(sys: &WindowsSystem, hive: Hive, key: &str, name: &str) -> Option<u32> {
    match sys.get_value(hive, key, name) {
        Ok(Some(RegValue::Dword(v))) => Some(v),
        Ok(Some(RegValue::Sz(s))) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Expands %VARS% in a registry path.
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) if j > 0 => {
                let var = &after[..j];
                match std::env::var(var) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(var);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `"C:\x\app.exe",0` → `C:\x\app.exe`.
pub fn icon_path(s: &str) -> Option<PathBuf> {
    let s = s.trim();
    let s = match s.rfind(',') {
        Some(i) if s[i + 1..].trim().trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) => &s[..i],
        _ => s,
    };
    let s = expand_env(s.trim().trim_matches('"'));
    (!s.is_empty()).then(|| PathBuf::from(s))
}

/// Parses `YYYYMMDD`.
fn install_date(s: &str) -> Option<SystemTime> {
    let s = s.trim();
    if s.len() != 8 || !s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let d = chrono::NaiveDate::parse_from_str(s, "%Y%m%d").ok()?;
    let secs = d.and_hms_opt(12, 0, 0)?.and_utc().timestamp();
    (secs > 0).then(|| SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64))
}

/// A `{GUID}` product code.
fn guid(s: &str) -> Option<String> {
    let s = s.trim();
    (s.len() == 38 && s.starts_with('{') && s.ends_with('}')).then(|| s.to_uppercase())
}

/// `C:\Program Files\App\` → `C:\Program Files\App` (a drive root keeps its `\`).
fn trim_dir(s: &str) -> PathBuf {
    let t = s.trim_end_matches('\\');
    PathBuf::from(if t.ends_with(':') || t.is_empty() { s } else { t })
}

/// Inno Setup names its uninstaller unins000.exe, unins001.exe…
fn is_inno_uninstaller(exe: &str) -> bool {
    exe.strip_prefix("unins").and_then(|r| r.strip_suffix(".exe")).is_some_and(|n| n.len() == 3 && n.chars().all(|c| c.is_ascii_digit()))
}

/// Reads one uninstall entry. None for updates, system components and entries with no name.
pub fn read_entry(hive: Hive, root: &str, sub: &str) -> Option<App> {
    let sys = WindowsSystem;
    let key = format!(r"{root}\{sub}");
    let name = text(&sys, hive, &key, "DisplayName")?;
    if dword(&sys, hive, &key, "SystemComponent") == Some(1) || text(&sys, hive, &key, "ParentKeyName").is_some() {
        return None;
    }
    if let Some(rt) = text(&sys, hive, &key, "ReleaseType") {
        if ["update", "hotfix", "security update", "service pack"].contains(&rt.to_lowercase().as_str()) {
            return None;
        }
    }
    let uninstall = text(&sys, hive, &key, "UninstallString");
    let quiet = text(&sys, hive, &key, "QuietUninstallString");
    let windows_installer = dword(&sys, hive, &key, "WindowsInstaller") == Some(1);
    let msi_product = guid(sub).filter(|_| windows_installer || uninstall.as_deref().is_some_and(|u| u.to_lowercase().contains("msiexec")));
    let icon = text(&sys, hive, &key, "DisplayIcon").and_then(|s| icon_path(&s)).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")));
    let install_location = text(&sys, hive, &key, "InstallLocation")
        .map(|s| trim_dir(&expand_env(s.trim_matches('"'))))
        .filter(|p| p.is_absolute())
        .or_else(|| icon.as_ref().and_then(|i| i.parent()).filter(|p| p.components().count() > 2).map(Path::to_path_buf));
    let installer = if msi_product.is_some() {
        Installer::Msi
    } else if sub.to_lowercase().ends_with("_is1") || uninstall.as_deref().is_some_and(|u| run::exe_name(u).is_some_and(|e| is_inno_uninstaller(&e))) {
        Installer::Inno
    } else if uninstall.as_deref().and_then(run::exe_path).is_some_and(|p| run::is_nsis(&p)) {
        Installer::Nsis
    } else {
        Installer::Other
    };
    let mut exes = Vec::new();
    if let Some(i) = &icon {
        if let Some(n) = i.file_name() {
            exes.push(n.to_string_lossy().to_lowercase());
        }
    }
    Some(App {
        id: format!(r"{}\{key}", hive.short()),
        publisher: text(&sys, hive, &key, "Publisher").unwrap_or_default(),
        version: text(&sys, hive, &key, "DisplayVersion").unwrap_or_default(),
        source: Source::Desktop,
        hive: Some(hive),
        installed: text(&sys, hive, &key, "InstallDate").and_then(|d| install_date(&d)).or_else(|| key_written(hive, &key)),
        reported_size: dword(&sys, hive, &key, "EstimatedSize").filter(|&k| k > 0).map(|k| k as u64 * 1024),
        size: None,
        last_used: None,
        cannot_remove: dword(&sys, hive, &key, "NoRemove") == Some(1) || (uninstall.is_none() && msi_product.is_none()),
        uninstall,
        quiet_uninstall: quiet,
        msi_product,
        package_full_name: None,
        installer,
        winget_id: None,
        icon,
        exes,
        install_location,
        key: Some(key),
        name,
    })
}

/// Desktop programs from the registry, without duplicates.
pub fn desktop_apps() -> Vec<App> {
    let mut out: Vec<App> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (hive, root, _) in UNINSTALL_KEYS {
        for sub in subkeys(hive, root).unwrap_or_default() {
            if let Some(a) = read_entry(hive, root, &sub) {
                if seen.insert((a.name.to_lowercase(), a.version.to_lowercase())) {
                    out.push(a);
                }
            }
        }
    }
    out
}

#[derive(Deserialize)]
struct StoreRow {
    n: String,
    full: String,
    v: Option<String>,
    publisher: Option<String>,
    loc: Option<String>,
    dn: Option<String>,
}

/// Removable Store apps (not system apps or frameworks), with Start menu names.
pub fn store_apps() -> Result<Vec<App>> {
    let script = r#"$start=@{}; Get-StartApps | ForEach-Object { $i=$_.AppID.IndexOf('!'); if($i -gt 0){ $f=$_.AppID.Substring(0,$i); if(-not $start.ContainsKey($f)){ $start[$f]=$_.Name } } }
@(Get-AppxPackage -PackageTypeFilter Main | Where-Object { -not $_.NonRemovable -and -not $_.IsFramework -and "$($_.SignatureKind)" -ne 'System' } | ForEach-Object { [pscustomobject]@{ n=$_.Name; full=$_.PackageFullName; v="$($_.Version)"; publisher=$_.Publisher; loc=$_.InstallLocation; dn=$start[$_.PackageFamilyName] } }) | ConvertTo-Json -Compress"#;
    let out = cmd::powershell(script)?;
    Ok(parse_store(&out))
}

pub fn parse_store(json: &str) -> Vec<App> {
    let json = json.trim();
    if json.is_empty() {
        return Vec::new();
    }
    let rows: Vec<StoreRow> = if json.starts_with('[') { serde_json::from_str(json).unwrap_or_default() } else { serde_json::from_str::<StoreRow>(json).map(|r| vec![r]).unwrap_or_default() };
    rows.into_iter()
        .map(|r| {
            let loc = r.loc.filter(|l| !l.is_empty()).map(PathBuf::from);
            App {
                id: format!("store:{}", r.full),
                name: r.dn.filter(|d| !d.is_empty() && !d.starts_with("ms-resource:")).unwrap_or_else(|| r.n.clone()),
                publisher: r.publisher.as_deref().map(publisher_from_cert).unwrap_or_default(),
                version: r.v.unwrap_or_default(),
                source: Source::Store,
                hive: None,
                key: None,
                installed: loc.as_ref().and_then(|l| std::fs::metadata(l).and_then(|m| m.created()).ok()),
                install_location: loc,
                reported_size: None,
                size: None,
                last_used: None,
                uninstall: None,
                quiet_uninstall: None,
                msi_product: None,
                package_full_name: Some(r.full),
                installer: Installer::Store,
                winget_id: None,
                icon: None,
                exes: Vec::new(),
                cannot_remove: false,
            }
        })
        .collect()
}

/// `CN=Spotify AB, O=Spotify AB, C=SE` → `Spotify AB`.
pub fn publisher_from_cert(s: &str) -> String {
    let part = |k: &str| s.split(',').map(str::trim).find_map(|p| p.strip_prefix(k)).map(|v| v.trim_matches('"').to_string());
    part("O=").or_else(|| part("CN=")).unwrap_or_else(|| s.to_string())
}

/// winget's view: display name (lower case) → package id, for apps that came
/// from the winget source.
pub fn winget_names() -> Result<HashMap<String, String>> {
    let o = cmd::run("winget", &["list", "--disable-interactivity"])?;
    Ok(parse_winget_list(&o.stdout))
}

/// Reads `winget list`'s table: `Name  Id  Version  Available  Source`.
pub fn parse_winget_list(table: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let lines: Vec<&str> = table.lines().map(|l| l.rsplit('\r').next().unwrap_or(l)).collect();
    let Some(hi) = lines.iter().position(|l| l.starts_with("Name") && l.contains(" Id ")) else { return out };
    let header: Vec<char> = lines[hi].chars().collect();
    let col = |name: &str| -> Option<usize> {
        let h: String = header.iter().collect();
        h.find(name).map(|b| h[..b].chars().count())
    };
    let (Some(id_at), Some(ver_at)) = (col(" Id ").map(|i| i + 1), col(" Version ").map(|i| i + 1)) else { return out };
    let src_at = col(" Source").map(|i| i + 1);
    for l in &lines[hi + 1..] {
        let c: Vec<char> = l.chars().collect();
        if c.len() <= id_at || c.iter().all(|&ch| ch == '-') {
            continue;
        }
        let cut = |a: usize, b: usize| -> String { c[a.min(c.len())..b.min(c.len())].iter().collect::<String>().trim().to_string() };
        let name = cut(0, id_at);
        let id = cut(id_at, ver_at).split_whitespace().next().unwrap_or("").to_string();
        let source = src_at.map(|s| cut(s, c.len())).unwrap_or_default();
        if source.eq_ignore_ascii_case("winget") && !id.is_empty() && !id.starts_with("ARP\\") && !id.starts_with("MSIX\\") {
            out.insert(name.trim_end_matches('…').to_lowercase(), id);
        }
    }
    out
}

/// Tags apps with their winget id by display name (winget cuts long names with "…").
pub fn match_winget(apps: &mut [App], names: &HashMap<String, String>) {
    for a in apps.iter_mut() {
        let n = a.name.to_lowercase();
        a.winget_id = names.get(&n).cloned().or_else(|| names.iter().find(|(k, _)| k.len() >= 12 && n.starts_with(k.as_str())).map(|(_, v)| v.clone()));
    }
}

/// Last run time per exe (lower case), from Prefetch. Needs admin.
pub fn prefetch_times(windows: &Path) -> HashMap<String, SystemTime> {
    let mut out: HashMap<String, SystemTime> = HashMap::new();
    let Ok(rd) = std::fs::read_dir(windows.join("Prefetch")) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        let Some(stem) = name.strip_suffix(".pf") else { continue };
        let Some(exe) = stem.rsplit_once('-').map(|(a, _)| a.to_string()) else { continue };
        if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
            let slot = out.entry(exe).or_insert(t);
            if t > *slot {
                *slot = t;
            }
        }
    }
    out
}

/// Exe names an app runs: its icon's exe plus exes in its folder (one level down).
fn exes_in(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let look = |d: &Path, out: &mut Vec<String>| {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten().take(400) {
                let n = e.file_name().to_string_lossy().to_lowercase();
                if n.ends_with(".exe") && !n.starts_with("unins") && !n.contains("uninstall") && !n.contains("crashpad") && !n.contains("crash_handler") {
                    out.push(n);
                }
            }
        }
    };
    look(dir, &mut out);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten().take(60) {
            if e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink()) {
                look(&e.path(), &mut out);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A folder it's safe and meaningful to measure for one app.
fn measurable(loc: &Path, guard: &Guard) -> bool {
    loc.is_dir() && loc.components().count() >= 3 && guard.check(loc, Intent::Automatic).is_ok()
}

/// An app whose folder holds other apps (Steam and its games) counts only
/// its own files, so nothing is counted twice.
pub fn subtract_nested(apps: &mut [App]) {
    let locs: Vec<(usize, String, u64)> = apps.iter().enumerate().filter_map(|(i, a)| Some((i, crate::safety::normalize(a.install_location.as_ref()?)?, a.size?))).collect();
    for (i, outer, _) in &locs {
        let inner: u64 = locs.iter().filter(|(j, n, _)| j != i && n.starts_with(&format!("{outer}\\"))).map(|(_, _, s)| s).sum();
        if inner > 0 {
            if let Some(s) = apps[*i].size.as_mut() {
                *s = s.saturating_sub(inner);
            }
        }
    }
}

/// Everything: desktop and Store apps, measured, with last used (when admin)
/// and winget ids. `progress(label)` reports what it's doing.
pub fn list(include_store: bool, measure_sizes: bool, progress: &dyn Fn(&str), cancel: &(dyn Fn() -> bool + Sync)) -> Vec<App> {
    progress("Reading Apps & features…");
    let (mut apps, store, winget) = std::thread::scope(|s| {
        let store = s.spawn(|| if include_store { store_apps().unwrap_or_default() } else { Vec::new() });
        let winget = s.spawn(|| winget_names().unwrap_or_default());
        let desk = desktop_apps();
        (desk, store.join().unwrap_or_default(), winget.join().unwrap_or_default())
    });
    apps.extend(store);
    match_winget(&mut apps, &winget);
    if measure_sizes {
        progress("Measuring install folders…");
        let guard = Guard::system();
        apps.par_iter_mut().for_each(|a| {
            if cancel() {
                return;
            }
            if let Some(loc) = a.install_location.clone() {
                if measurable(&loc, &guard) {
                    let (bytes, _) = crate::delete::measure(&loc, &|| cancel());
                    if bytes > 0 {
                        a.size = Some(bytes);
                    }
                    let mut ex = exes_in(&loc);
                    a.exes.append(&mut ex);
                    a.exes.sort();
                    a.exes.dedup();
                }
            }
        });
    }
    subtract_nested(&mut apps);
    let windows = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into()));
    let pf = prefetch_times(&windows);
    if !pf.is_empty() {
        for a in &mut apps {
            a.last_used = a.exes.iter().filter_map(|e| pf.get(e)).max().copied();
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_parsers() {
        assert_eq!(icon_path(r#""C:\Program Files\App\app.exe",0"#), Some(PathBuf::from(r"C:\Program Files\App\app.exe")));
        assert_eq!(icon_path(r"C:\x\a.exe,-101"), Some(PathBuf::from(r"C:\x\a.exe")));
        assert_eq!(icon_path(r"C:\x,y\a.ico"), Some(PathBuf::from(r"C:\x,y\a.ico")));
        assert!(install_date("20240131").is_some());
        assert!(install_date("2024-01-31").is_none());
        assert_eq!(guid("{23170F69-40C1-2702-2600-000001000000}").as_deref(), Some("{23170F69-40C1-2702-2600-000001000000}"));
        assert_eq!(guid("7-Zip"), None);
        assert_eq!(publisher_from_cert("CN=Spotify AB, O=Spotify AB, L=Stockholm, C=SE"), "Spotify AB");
        assert_eq!(publisher_from_cert("CN=33F0F141-36F3-4EC2-A77D-51B53D0BA0E4"), "33F0F141-36F3-4EC2-A77D-51B53D0BA0E4");
        std::env::set_var("MOTIONTOOL_TEST_VAR", r"C:\T");
        assert_eq!(expand_env(r"%MOTIONTOOL_TEST_VAR%\a\%NOPE_NOT_SET%\b"), r"C:\T\a\%NOPE_NOT_SET%\b");
    }

    #[test]
    fn winget_table() {
        let t = "\r  \rName                                Id                                      Version      Available    Source\n-------------------------------------------------------------------------------------------------------\n7-Zip 26.02 (x64)                   7zip.7zip                               26.02        26.06        winget\nArtCraft Launcher                   ARP\\Machine\\X64\\{FB9F21B4-8E3C}          0.19.2\nBrave                               ARP\\Machine\\X86\\BraveSoftware Brave      158.1\nMicrosoft Visual C++ 2015-2022 Re…  Microsoft.VCRedist.2015+.x64            14.44                     winget\nClaude                              Anthropic.Claude                        18.35                     winget\n";
        let m = parse_winget_list(t);
        assert_eq!(m.get("7-zip 26.02 (x64)").map(String::as_str), Some("7zip.7zip"));
        assert_eq!(m.get("claude").map(String::as_str), Some("Anthropic.Claude"));
        assert!(!m.values().any(|v| v.starts_with("ARP")));
        let mut apps = vec![parse_store(r#"{"n":"x","full":"x_1","dn":"Microsoft Visual C++ 2015-2022 Redistributable (x64) - 14.44"}"#).remove(0)];
        match_winget(&mut apps, &m);
        assert_eq!(apps[0].winget_id.as_deref(), Some("Microsoft.VCRedist.2015+.x64"));
    }

    #[test]
    fn store_json() {
        let apps = parse_store(r#"[{"n":"SpotifyAB.SpotifyMusic","full":"SpotifyAB.SpotifyMusic_1.2_x64__zpdnekdrzrea0","v":"1.2","publisher":"CN=Spotify AB, O=Spotify AB","loc":"C:\\Program Files\\WindowsApps\\x","dn":"Spotify"},{"n":"Microsoft.Thing","full":"Microsoft.Thing_1_x64__8wekyb3d8bbwe","v":"1","publisher":"CN=Microsoft Corporation, O=Microsoft Corporation","loc":null,"dn":null}]"#);
        assert_eq!(apps.len(), 2);
        assert_eq!((apps[0].name.as_str(), apps[0].publisher.as_str(), apps[0].installer), ("Spotify", "Spotify AB", Installer::Store));
        assert_eq!(apps[1].name, "Microsoft.Thing");
        assert!(apps[0].can_be_quiet());
    }

    #[test]
    fn nested_apps_count_once() {
        let mk = |loc: &str, size: u64| {
            let mut a = parse_store(r#"{"n":"x","full":"x"}"#).remove(0);
            a.install_location = Some(PathBuf::from(loc));
            a.size = Some(size);
            a
        };
        let mut apps = vec![mk(r"C:\Steam", 300), mk(r"C:\Steam\steamapps\common\Game", 200), mk(r"C:\Steamy", 50)];
        subtract_nested(&mut apps);
        assert_eq!(apps.iter().map(|a| a.size.unwrap()).collect::<Vec<_>>(), vec![100, 200, 50]);
    }

    /// Read-only: this PC has programs installed, with names.
    #[test]
    fn reads_real_programs() {
        let apps = desktop_apps();
        assert!(!apps.is_empty());
        assert!(apps.iter().all(|a| !a.name.is_empty() && a.hive.is_some()));
    }
}
