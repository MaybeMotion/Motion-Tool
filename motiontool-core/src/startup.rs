//! Startup & Services: what starts with Windows, and curated service advice.
//!
//! * Startup apps come from the Run keys (yours, all users, 32-bit), both
//!   Startup folders and scheduled tasks that run at sign-in or boot (not
//!   Windows' own under `\Microsoft\`).
//! * Turning a Run key or Startup folder entry off works like Task Manager:
//!   the entry stays and a flag under `StartupApproved` marks it disabled, so
//!   the app's own settings aren't touched. Tasks are disabled in Task
//!   Scheduler. Every change goes through History and can be undone.
//! * The impact is an estimate from how much the app loads (its folder),
//!   labelled as such: Windows only measures it during boot.
//! * Services: a curated list (services.toml) with a recommendation each.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::history::Action;
use crate::meta::Risk;
use crate::system::{value_names, Hive, RegValue, StartType, System};
use crate::uninstall::run::split_command;
use crate::{cmd, Error, Result};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A value under a Run key.
    Run { hive: Hive, key: String, value: String },
    /// A shortcut in a Startup folder.
    Folder { common: bool, file: PathBuf },
    /// A scheduled task (full path).
    Task { path: String },
}

impl Place {
    pub fn label(&self) -> &'static str {
        match self {
            Place::Run { hive: Hive::CurrentUser, .. } => "Run key (you)",
            Place::Run { key, .. } if key.contains("WOW6432Node") => "Run key (all users, 32-bit)",
            Place::Run { .. } => "Run key (all users)",
            Place::Folder { common: false, .. } => "Startup folder (you)",
            Place::Folder { common: true, .. } => "Startup folder (all users)",
            Place::Task { .. } => "Scheduled task",
        }
    }
    pub fn needs_admin(&self) -> bool {
        match self {
            Place::Run { hive, .. } => hive.needs_admin(),
            Place::Folder { common, .. } => *common,
            Place::Task { .. } => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Impact {
    Low,
    Medium,
    High,
    /// Its program is missing, or it couldn't be measured.
    Unknown,
}

impl Impact {
    pub fn label(self) -> &'static str {
        match self {
            Impact::Low => "Low",
            Impact::Medium => "Medium",
            Impact::High => "High",
            Impact::Unknown => "Unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub command: String,
    pub exe: Option<PathBuf>,
    pub publisher: String,
    pub description: String,
    pub place: Place,
    pub enabled: bool,
    /// The program it starts doesn't exist any more.
    pub missing: bool,
    pub impact: Impact,
    /// What the impact estimate is based on: the bytes in the program's folder.
    pub loads: u64,
}

/// Where the on/off flag for a Run value or Startup folder file lives.
pub fn approved_key(place: &Place) -> Option<(Hive, String, String)> {
    match place {
        Place::Run { hive, key, value } => {
            let sub = if key.contains("WOW6432Node") { "Run32" } else { "Run" };
            Some((*hive, format!(r"{APPROVED}\{sub}"), value.clone()))
        }
        Place::Folder { common, file } => {
            let hive = if *common { Hive::LocalMachine } else { Hive::CurrentUser };
            Some((hive, format!(r"{APPROVED}\StartupFolder"), file.file_name()?.to_string_lossy().to_string()))
        }
        Place::Task { .. } => None,
    }
}

/// The flag's bytes: even first byte = on, odd = off (02 / 03, sometimes 06 / 07).
pub fn approved_enabled(v: Option<&RegValue>) -> bool {
    match v {
        Some(RegValue::Binary(b)) => b.first().is_none_or(|x| x % 2 == 0),
        _ => true,
    }
}

/// The value Task Manager writes: 03 + time for off, 02 + zeros for on.
pub fn approved_value(enabled: bool) -> RegValue {
    let mut b = vec![if enabled { 2 } else { 3 }, 0, 0, 0];
    let stamp = if enabled {
        0u64
    } else {
        (chrono::Utc::now().timestamp().max(0) as u64 + 11_644_473_600) * 10_000_000
    };
    b.extend(stamp.to_le_bytes());
    RegValue::Binary(b)
}

/// The History steps that turn an entry on or off.
pub fn toggle_actions(e: &Entry, enable: bool) -> Vec<Action> {
    match &e.place {
        Place::Task { path } => vec![Action::TaskEnabled { path: path.clone(), enabled: enable }],
        p => approved_key(p).map(|(hive, key, name)| vec![Action::RegSet { hive, key, name, value: approved_value(enable) }]).unwrap_or_default(),
    }
}

/// The History step that removes a Run entry whose program is gone.
pub fn remove_actions(e: &Entry) -> Vec<Action> {
    match &e.place {
        Place::Run { hive, key, value } => vec![Action::RegDelete { hive: *hive, key: key.clone(), name: value.clone() }],
        _ => Vec::new(),
    }
}

/// The program a command line starts, made absolute where possible.
pub fn program_of(command: &str) -> Option<PathBuf> {
    let (prog, _) = split_command(command)?;
    if prog.is_empty() {
        return None;
    }
    let p = PathBuf::from(&prog);
    if p.is_absolute() {
        return Some(p);
    }
    // A bare name: System32 or PATH.
    let sys32 = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into())).join("System32");
    let name = if prog.to_lowercase().ends_with(".exe") { prog.clone() } else { format!("{prog}.exe") };
    if sys32.join(&name).is_file() {
        return Some(sys32.join(&name));
    }
    std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join(&name)).find(|c| c.is_file()))
}

/// Bytes the program loads, roughly: the files directly in its folder.
fn folder_bytes(exe: &Path) -> u64 {
    let Some(dir) = exe.parent() else { return 0 };
    std::fs::read_dir(dir).map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()).unwrap_or(0)
}

pub fn impact_for(loads: u64, missing: bool) -> Impact {
    if missing || loads == 0 {
        Impact::Unknown
    } else if loads < 15 << 20 {
        Impact::Low
    } else if loads < 120 << 20 {
        Impact::Medium
    } else {
        Impact::High
    }
}

/// CompanyName and FileDescription from an exe's version info.
pub fn version_info(exe: &Path) -> (String, String) {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let path = HSTRING::from(exe.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return Default::default();
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(&path, None, size, buf.as_mut_ptr() as *mut _).is_err() {
            return Default::default();
        }
        // The first language/codepage pair.
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let mut lang = (0x0409u16, 0x04B0u16);
        if VerQueryValueW(buf.as_ptr() as *const _, &HSTRING::from(r"\VarFileInfo\Translation"), &mut ptr, &mut len).as_bool() && len >= 4 {
            let p = ptr as *const u16;
            lang = (*p, *p.add(1));
        }
        let get = |field: &str| -> String {
            let q = HSTRING::from(format!(r"\StringFileInfo\{:04x}{:04x}\{field}", lang.0, lang.1));
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            if VerQueryValueW(buf.as_ptr() as *const _, &q, &mut ptr, &mut len).as_bool() && len > 0 {
                let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
                let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
                String::from_utf16_lossy(&s[..end]).trim().to_string()
            } else {
                String::new()
            }
        };
        (get("CompanyName"), get("FileDescription"))
    }
}

fn entry(id: String, name: String, command: String, place: Place, enabled: bool) -> Entry {
    let exe = program_of(&command);
    let missing = exe.as_ref().is_some_and(|p| !p.exists());
    let (publisher, description) = exe.as_ref().filter(|_| !missing).map(|p| version_info(p)).unwrap_or_default();
    let loads = exe.as_ref().filter(|_| !missing).map(|p| folder_bytes(p)).unwrap_or(0);
    Entry { id, name, command, exe, publisher, description, place, enabled, missing, impact: impact_for(loads, missing), loads }
}

/// Run-key and Startup-folder entries.
pub fn run_entries(sys: &dyn System, startup_user: &Path, startup_common: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    for (hive, key) in [(Hive::CurrentUser, RUN.to_string()), (Hive::LocalMachine, RUN.to_string()), (Hive::LocalMachine, RUN32.to_string())] {
        for value in value_names(hive, &key).unwrap_or_default() {
            let command = match sys.get_value(hive, &key, &value) {
                Ok(Some(RegValue::Sz(s) | RegValue::ExpandSz(s))) => s,
                _ => continue,
            };
            let place = Place::Run { hive, key: key.clone(), value: value.clone() };
            let enabled = approved_key(&place).map(|(h, k, n)| approved_enabled(sys.get_value(h, &k, &n).ok().flatten().as_ref())).unwrap_or(true);
            out.push(entry(format!(r"{}\{key}\{value}", hive.short()), value, command, place, enabled));
        }
    }
    for (dir, common) in [(startup_user, false), (startup_common, true)] {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let file = e.path();
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.eq_ignore_ascii_case("desktop.ini") || !file.is_file() {
                continue;
            }
            let command = if fname.to_lowercase().ends_with(".lnk") {
                crate::uninstall::leftovers::shortcut_target(&file).map(|t| format!("\"{}\"", t.display())).unwrap_or_default()
            } else {
                format!("\"{}\"", file.display())
            };
            let place = Place::Folder { common, file: file.clone() };
            let enabled = approved_key(&place).map(|(h, k, n)| approved_enabled(sys.get_value(h, &k, &n).ok().flatten().as_ref())).unwrap_or(true);
            let name = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(fname);
            out.push(entry(format!("folder:{}", file.display()), name, command, place, enabled));
        }
    }
    out
}

#[derive(Deserialize)]
struct TaskRow {
    name: String,
    path: String,
    state: Option<i64>,
    exe: Option<String>,
    args: Option<String>,
}

/// Scheduled tasks (not Windows' own) that run at sign-in or boot.
pub fn task_entries() -> Result<Vec<Entry>> {
    let script = r#"@(Get-ScheduledTask | Where-Object { $_.TaskPath -notlike '\Microsoft\*' -and ($_.Triggers | Where-Object { $_.CimClass.CimClassName -in 'MSFT_TaskLogonTrigger','MSFT_TaskBootTrigger' }) } | ForEach-Object { $a = @($_.Actions | Where-Object { $_.Execute })[0]; [pscustomobject]@{ name=$_.TaskName; path=$_.TaskPath; state=[int]$_.State; exe=$a.Execute; args=$a.Arguments } }) | ConvertTo-Json -Compress"#;
    let out = cmd::powershell(script)?;
    Ok(parse_tasks(&out))
}

pub fn parse_tasks(json: &str) -> Vec<Entry> {
    let json = json.trim();
    if json.is_empty() {
        return Vec::new();
    }
    let rows: Vec<TaskRow> = if json.starts_with('[') { serde_json::from_str(json).unwrap_or_default() } else { serde_json::from_str::<TaskRow>(json).map(|r| vec![r]).unwrap_or_default() };
    rows.into_iter()
        .map(|r| {
            let path = format!("{}{}", r.path, r.name);
            let exe = r.exe.unwrap_or_default();
            let command = format!("{} {}", if exe.contains(' ') && !exe.starts_with('"') { format!("\"{exe}\"") } else { exe }, r.args.unwrap_or_default()).trim().to_string();
            // State 1 = Disabled.
            entry(format!("task:{path}"), r.name, command, Place::Task { path }, r.state != Some(1))
        })
        .collect()
}

/// Everything that starts with Windows.
pub fn list(sys: &dyn System) -> Vec<Entry> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from).unwrap_or_default();
    let user = env("APPDATA").join(r"Microsoft\Windows\Start Menu\Programs\Startup");
    let common = env("ProgramData").join(r"Microsoft\Windows\Start Menu\Programs\StartUp");
    let mut out = run_entries(sys, &user, &common);
    out.extend(task_entries().unwrap_or_default());
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

// ---------------------------------------------------------------- services

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Recommend {
    Keep,
    Manual,
    Disabled,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ServiceAdvice {
    pub name: String,
    pub title: String,
    pub category: String,
    pub recommend: Recommend,
    pub risk: Risk,
    pub why: String,
}

impl ServiceAdvice {
    /// The start type to set, if the recommendation isn't met.
    pub fn wanted(&self, now: StartType) -> Option<StartType> {
        match (self.recommend, now) {
            (Recommend::Keep, _) => None,
            (Recommend::Manual, StartType::Manual | StartType::Disabled) => None,
            (Recommend::Manual, StartType::Automatic | StartType::AutomaticDelayed) => Some(StartType::Manual),
            (Recommend::Disabled, StartType::Disabled) => None,
            (Recommend::Disabled, StartType::Boot | StartType::System) => None,
            (Recommend::Disabled, _) => Some(StartType::Disabled),
            (Recommend::Manual, StartType::Boot | StartType::System) => None,
        }
    }
    pub fn action(&self, start: StartType) -> Action {
        Action::ServiceStart { service: self.name.clone(), start }
    }
}

#[derive(Deserialize)]
struct ServiceFile {
    service: Vec<ServiceAdvice>,
}

pub fn services_catalogue() -> Result<Vec<ServiceAdvice>> {
    let f: ServiceFile = toml::from_str(include_str!("../services.toml")).map_err(|e| Error::Parse { file: "services.toml".into(), msg: e.to_string() })?;
    Ok(f.service)
}

/// The curated services on this PC with their start type now.
pub fn services(sys: &dyn System) -> Result<Vec<(ServiceAdvice, StartType)>> {
    Ok(services_catalogue()?.into_iter().filter_map(|s| sys.service_start(&s.name).ok().flatten().map(|now| (s, now))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Engine;
    use crate::system::MemorySystem;
    use crate::testutil::TempDir;

    #[test]
    fn approved_flags() {
        assert!(approved_enabled(None));
        assert!(approved_enabled(Some(&RegValue::Binary(vec![2, 0, 0, 0]))));
        assert!(approved_enabled(Some(&RegValue::Binary(vec![6, 0]))));
        assert!(!approved_enabled(Some(&RegValue::Binary(vec![3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]))));
        assert!(!approved_enabled(Some(&RegValue::Binary(vec![7]))));
        let RegValue::Binary(off) = approved_value(false) else { panic!() };
        assert_eq!((off.len(), off[0]), (12, 3));
        assert_ne!(&off[4..], &[0u8; 8], "disabled carries a time");
        assert_eq!(approved_value(true), RegValue::Binary(vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        let p = Place::Run { hive: Hive::LocalMachine, key: RUN32.into(), value: "Steam".into() };
        assert_eq!(approved_key(&p).unwrap().1, format!(r"{APPROVED}\Run32"));
    }

    #[test]
    fn disabling_through_history_round_trips() {
        let sys = MemorySystem::default();
        sys.set_value(Hive::CurrentUser, RUN, "Discord", &RegValue::Sz(r#""C:\Discord\Update.exe" --processStart Discord.exe"#.into())).unwrap();
        let e = entry("x".into(), "Discord".into(), r#""C:\Discord\Update.exe" --processStart Discord.exe"#.into(), Place::Run { hive: Hive::CurrentUser, key: RUN.into(), value: "Discord".into() }, true);
        assert!(e.missing && e.impact == Impact::Unknown);
        let d = TempDir::new();
        let eng = Engine::new(&sys, d.path().join("h.toml"));
        let id = eng.apply("Disable Discord at startup", "startup", &toggle_actions(&e, false), false).unwrap().entry_id.unwrap();
        let (h, k, n) = approved_key(&e.place).unwrap();
        assert!(!approved_enabled(sys.get_value(h, &k, &n).unwrap().as_ref()));
        assert!(sys.get_value(Hive::CurrentUser, RUN, "Discord").unwrap().is_some(), "the Run value itself is untouched");
        eng.undo(&[id], false).unwrap();
        assert_eq!(sys.get_value(h, &k, &n).unwrap(), None, "undo puts it back exactly (no flag)");
    }

    #[test]
    fn programs_from_commands() {
        assert_eq!(program_of(r#""C:\Program Files\Steam\steam.exe" -silent"#), Some(PathBuf::from(r"C:\Program Files\Steam\steam.exe")));
        let rundll = program_of("rundll32.exe shell32.dll,Control_RunDLL").unwrap();
        assert!(rundll.ends_with("rundll32.exe") && rundll.is_absolute());
        assert_eq!(impact_for(0, false), Impact::Unknown);
        assert_eq!(impact_for(2 << 20, false), Impact::Low);
        assert_eq!(impact_for(60 << 20, false), Impact::Medium);
        assert_eq!(impact_for(300 << 20, false), Impact::High);
        let (company, _) = version_info(&rundll);
        assert!(company.contains("Microsoft"), "{company}");
    }

    #[test]
    fn task_json() {
        let t = parse_tasks(r#"[{"name":"Updater","path":"\\Vendor\\","state":3,"exe":"C:\\Program Files\\Vendor\\up.exe","args":"/silent"},{"name":"Old","path":"\\","state":1,"exe":"C:\\gone.exe","args":null}]"#);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].place, Place::Task { path: r"\Vendor\Updater".into() });
        assert_eq!(t[0].command, r#""C:\Program Files\Vendor\up.exe" /silent"#);
        assert!(t[0].enabled && !t[1].enabled && t[1].missing);
        assert_eq!(toggle_actions(&t[1], true), vec![Action::TaskEnabled { path: r"\Old".into(), enabled: true }]);
    }

    #[test]
    fn service_advice() {
        let cat = services_catalogue().unwrap();
        assert!(cat.len() >= 30);
        let diag = cat.iter().find(|s| s.name == "DiagTrack").unwrap();
        assert_eq!(diag.wanted(StartType::Automatic), Some(StartType::Disabled));
        assert_eq!(diag.wanted(StartType::Disabled), None);
        let maps = cat.iter().find(|s| s.name == "MapsBroker").unwrap();
        assert_eq!(maps.wanted(StartType::AutomaticDelayed), Some(StartType::Manual));
        assert_eq!(maps.wanted(StartType::Disabled), None, "already off is fine");
        let search = cat.iter().find(|s| s.name == "WSearch").unwrap();
        assert_eq!(search.wanted(StartType::Disabled), None);
        // Names are unique.
        let mut names: Vec<_> = cat.iter().map(|s| s.name.to_lowercase()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), cat.len());
    }

    #[test]
    fn real_startup_is_read() {
        let sys = crate::system::WindowsSystem;
        let entries = run_entries(&sys, Path::new(r"C:\nonexistent"), Path::new(r"C:\nonexistent"));
        for e in &entries {
            assert!(!e.name.is_empty());
        }
        assert!(!services(&sys).unwrap().is_empty());
    }
}
