//! Drive Cleaner: temp folders, update and delivery caches, crash dumps,
//! thumbnail cache, the Recycle Bin, Windows.old, browser caches (cookies and
//! history are separate opt-ins), GPU shader caches, launcher caches, dev
//! caches, stale Rust `target` folders and the component store (DISM).
//!
//! Every item is measured first ([`scan`]) and shows its size before anything
//! is cleaned. Cleaning goes through [`delete`](crate::delete): every path is
//! checked by the [`Guard`] when measured and again right before deleting.
//! These are caches that Windows and apps rebuild, so they're deleted outright
//! (sending 50,000 temp files to the Recycle Bin would free nothing). Files
//! that are in use are skipped, not forced.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::delete::{self, Mode, Plan, Target};
use crate::meta::Risk;
use crate::safety::Guard;
use crate::system::{Hive, RegValue, System, WindowsSystem};
use crate::{cmd, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    System,
    Browsers,
    Gpu,
    Apps,
    Dev,
    Advanced,
}

impl Group {
    pub const ALL: [Group; 6] = [Group::System, Group::Browsers, Group::Gpu, Group::Apps, Group::Dev, Group::Advanced];
    pub fn label(self) -> &'static str {
        match self {
            Group::System => "Windows",
            Group::Browsers => "Browsers",
            Group::Gpu => "Shader caches",
            Group::Apps => "Apps & launchers",
            Group::Dev => "Developer caches",
            Group::Advanced => "Advanced",
        }
    }
}

/// What a rule cleans.
#[derive(Clone, Debug)]
pub enum How {
    /// `contents`: everything inside these folders (the folders stay).
    /// `whole`: these files or folders themselves. Both may use `*` in a
    /// path component. Items changed in the last `min_age_hours` are kept.
    Paths { contents: Vec<PathBuf>, whole: Vec<PathBuf>, min_age_hours: u64 },
    RecycleBin,
    /// Left over from a Windows upgrade. Removed after taking ownership.
    WindowsOld(Vec<PathBuf>),
    /// `DISM /StartComponentCleanup`: superseded update files in WinSxS.
    ComponentStore,
    /// Rust `target` folders below `roots` not built for `days`.
    StaleTargets { roots: Vec<PathBuf>, days: u64 },
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub id: String,
    pub group: Group,
    pub name: String,
    pub description: String,
    /// A caveat shown in amber.
    pub note: Option<String>,
    pub risk: Risk,
    /// Ticked by "Recommended".
    pub recommended: bool,
    pub needs_admin: bool,
    /// Cookies or history: opt-in only, never part of "Recommended".
    pub private_data: bool,
    /// (exe, app name) that must be closed first.
    pub close_first: Vec<(String, String)>,
    pub how: How,
}

impl Rule {
    fn new(id: &str, group: Group, name: &str, description: &str, how: How) -> Rule {
        Rule {
            id: id.into(),
            group,
            name: name.into(),
            description: description.into(),
            note: None,
            risk: Risk::Safe,
            recommended: true,
            needs_admin: false,
            private_data: false,
            close_first: Vec::new(),
            how,
        }
    }
    fn note(mut self, n: &str) -> Rule {
        self.note = Some(n.into());
        self
    }
    fn risk(mut self, r: Risk) -> Rule {
        self.risk = r;
        self
    }
    fn optional(mut self) -> Rule {
        self.recommended = false;
        self
    }
    fn admin(mut self) -> Rule {
        self.needs_admin = true;
        self
    }
    fn private(mut self) -> Rule {
        self.private_data = true;
        self.recommended = false;
        self
    }
    fn close(mut self, exe: &[&str], app: &str) -> Rule {
        self.close_first = exe.iter().map(|e| (e.to_string(), app.to_string())).collect();
        self
    }

    /// The running app that has to be closed first, if any.
    pub fn blocked_by(&self, running: &HashSet<String>) -> Option<&str> {
        self.close_first.iter().find(|(exe, _)| running.contains(&exe.to_lowercase())).map(|(_, app)| app.as_str())
    }
}

fn paths(contents: &[PathBuf], whole: &[PathBuf]) -> How {
    How::Paths { contents: contents.to_vec(), whole: whole.to_vec(), min_age_hours: 0 }
}

/// Where things live on this PC (or in a test folder).
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub local: PathBuf,
    pub roaming: PathBuf,
    pub local_low: PathBuf,
    pub temp: PathBuf,
    pub windows: PathBuf,
    pub program_data: PathBuf,
    pub profile: PathBuf,
    pub system_drive: PathBuf,
    pub steam: Option<PathBuf>,
    pub cargo_home: PathBuf,
}

impl Places {
    pub fn system() -> Places {
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let profile = env("USERPROFILE").unwrap_or_else(|| PathBuf::from(r"C:\Users\Default"));
        let steam = match WindowsSystem.get_value(Hive::CurrentUser, r"Software\Valve\Steam", "SteamPath") {
            Ok(Some(RegValue::Sz(s) | RegValue::ExpandSz(s))) if !s.is_empty() => Some(PathBuf::from(s.replace('/', "\\"))),
            _ => None,
        };
        Places {
            local: env("LOCALAPPDATA").unwrap_or_else(|| profile.join(r"AppData\Local")),
            roaming: env("APPDATA").unwrap_or_else(|| profile.join(r"AppData\Roaming")),
            local_low: profile.join(r"AppData\LocalLow"),
            temp: env("TEMP").unwrap_or_else(|| profile.join(r"AppData\Local\Temp")),
            windows: env("WINDIR").unwrap_or_else(|| PathBuf::from(r"C:\Windows")),
            program_data: env("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")),
            system_drive: PathBuf::from(format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()))),
            steam,
            cargo_home: env("CARGO_HOME").unwrap_or_else(|| profile.join(".cargo")),
            profile,
        }
    }
}

/// Chromium browsers: (id, name, User Data under %LOCALAPPDATA%, exe).
const CHROMIUM: [(&str, &str, &str, &str); 4] = [
    ("chrome", "Google Chrome", r"Google\Chrome\User Data", "chrome.exe"),
    ("edge", "Microsoft Edge", r"Microsoft\Edge\User Data", "msedge.exe"),
    ("brave", "Brave", r"BraveSoftware\Brave-Browser\User Data", "brave.exe"),
    ("vivaldi", "Vivaldi", r"Vivaldi\User Data", "vivaldi.exe"),
];

/// Firefox-family browsers: (id, name, folder under Local and Roaming, exe).
const GECKO: [(&str, &str, &str, &str); 2] = [
    ("firefox", "Firefox", r"Mozilla\Firefox", "firefox.exe"),
    ("zen", "Zen", "zen", "zen.exe"),
];

/// Every rule that applies to this PC. System rules are always listed; the
/// rest only when the app or folder exists.
pub fn rules(p: &Places) -> Vec<Rule> {
    let mut out = Vec::new();
    let w = &p.windows;

    // Windows.
    out.push(Rule::new("user-temp", Group::System, "Your temporary files", "Files apps left in your Temp folder. Anything changed in the last 24 hours is kept, in case it's in use.", How::Paths { contents: vec![p.temp.clone()], whole: vec![], min_age_hours: 24 }));
    out.push(Rule::new("windows-temp", Group::System, "Windows temporary files", "The Windows Temp folder. Anything changed in the last 24 hours is kept.", How::Paths { contents: vec![w.join("Temp")], whole: vec![], min_age_hours: 24 }).admin());
    out.push(Rule::new("update-cache", Group::System, "Windows Update downloads", "Update files Windows already installed. It downloads them again if it ever needs them.", paths(&[w.join(r"SoftwareDistribution\Download")], &[])).admin());
    out.push(Rule::new("delivery-opt", Group::System, "Delivery Optimisation cache", "Update pieces Windows keeps to share with other PCs.", paths(&[w.join(r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache")], &[])).admin());
    out.push(Rule::new("crash-dumps", Group::System, "Crash dumps and error reports", "Memory dumps and Windows Error Reporting files from apps that crashed.", paths(&[p.local.join("CrashDumps"), p.local.join(r"Microsoft\Windows\WER\ReportArchive"), p.local.join(r"Microsoft\Windows\WER\ReportQueue")], &[])));
    out.push(Rule::new("system-dumps", Group::System, "System crash dumps", "Blue-screen memory dumps and system error reports. Only useful when you're diagnosing a crash.", paths(&[w.join("Minidump"), w.join("LiveKernelReports"), p.program_data.join(r"Microsoft\Windows\WER\ReportArchive"), p.program_data.join(r"Microsoft\Windows\WER\ReportQueue")], &[w.join("MEMORY.DMP")])).admin());
    out.push(Rule::new("thumbnails", Group::System, "Thumbnail cache", "Picture and video previews Explorer saved. They're rebuilt as you browse.", paths(&[], &[p.local.join(r"Microsoft\Windows\Explorer\thumbcache_*.db")])).note("Files Explorer has open are skipped."));
    out.push(Rule::new("recycle-bin", Group::System, "Recycle Bin", "Everything in the Recycle Bin, on every drive.", How::RecycleBin).optional().risk(Risk::Moderate).note("You can't get these files back afterwards."));

    // Browsers.
    for (id, name, data, exe) in CHROMIUM {
        let ud = p.local.join(data);
        if !ud.is_dir() {
            continue;
        }
        let prof = |rest: &str| ud.join("*").join(rest);
        out.push(Rule::new(&format!("{id}-cache"), Group::Browsers, &format!("{name} cache"), "Saved copies of web pages, scripts and GPU data. Pages load from the web again the first time.", paths(&[prof("Cache"), prof("Code Cache"), prof("GPUCache"), ud.join("ShaderCache"), ud.join("GrShaderCache"), ud.join("GraphiteDawnCache")], &[])).close(&[exe], name));
        out.push(Rule::new(&format!("{id}-cookies"), Group::Browsers, &format!("{name} cookies"), "Signs you out of websites and clears their saved preferences.", paths(&[], &[prof(r"Network\Cookies*"), prof("Cookies"), prof("Cookies-journal")])).private().risk(Risk::Moderate).close(&[exe], name));
        out.push(Rule::new(&format!("{id}-history"), Group::Browsers, &format!("{name} history"), "The list of sites you visited. Bookmarks and saved passwords are kept.", paths(&[], &[prof("History"), prof("History-journal"), prof("Visited Links"), prof("Top Sites"), prof("Top Sites-journal")])).private().risk(Risk::Moderate).close(&[exe], name));
    }
    for (id, name, dir, exe) in GECKO {
        let local = p.local.join(dir).join("Profiles");
        let roaming = p.roaming.join(dir).join("Profiles");
        if !local.is_dir() && !roaming.is_dir() {
            continue;
        }
        out.push(Rule::new(&format!("{id}-cache"), Group::Browsers, &format!("{name} cache"), "Saved copies of web pages and scripts.", paths(&[local.join(r"*\cache2"), local.join(r"*\startupCache")], &[])).close(&[exe], name));
        out.push(Rule::new(&format!("{id}-cookies"), Group::Browsers, &format!("{name} cookies"), "Signs you out of websites. (History and bookmarks share one file in Firefox, so clear history in the browser.)", paths(&[], &[roaming.join(r"*\cookies.sqlite*")])).private().risk(Risk::Moderate).close(&[exe], name));
    }

    // Shader caches.
    let shader_note = "Games may stutter for a little while as shaders are rebuilt.";
    let gpu = [
        ("nvidia-shaders", "NVIDIA shader cache", vec![p.local.join(r"NVIDIA\DXCache"), p.local.join(r"NVIDIA\GLCache"), p.local_low.join(r"NVIDIA\PerDriverVersion\DXCache"), p.local_low.join(r"NVIDIA\PerDriverVersion\GLCache"), p.local.join(r"NVIDIA Corporation\NV_Cache"), p.program_data.join(r"NVIDIA Corporation\NV_Cache")]),
        ("amd-shaders", "AMD shader cache", vec![p.local.join(r"AMD\DxCache"), p.local.join(r"AMD\DxcCache"), p.local.join(r"AMD\GLCache"), p.local.join(r"AMD\VkCache"), p.local.join(r"AMD\OglCache")]),
        ("intel-shaders", "Intel shader cache", vec![p.local_low.join(r"Intel\ShaderCache")]),
        ("directx-shaders", "DirectX shader cache", vec![p.local.join("D3DSCache")]),
    ];
    for (id, name, dirs) in gpu {
        if dirs.iter().any(|d| d.is_dir()) {
            out.push(Rule::new(id, Group::Gpu, name, "Compiled shaders your graphics driver saved for games and apps.", paths(&dirs, &[])).optional().risk(Risk::Moderate).note(shader_note));
        }
    }
    if let Some(steam) = &p.steam {
        let sc = steam.join(r"steamapps\shadercache");
        if sc.is_dir() {
            out.push(Rule::new("steam-shaders", Group::Gpu, "Steam shader pre-caches", "Shaders Steam downloaded for your games.", paths(&[sc], &[])).optional().risk(Risk::Moderate).note(shader_note).close(&["steam.exe"], "Steam"));
        }
    }

    // Apps & launchers.
    if let Some(steam) = &p.steam {
        if steam.is_dir() {
            out.push(Rule::new("steam-cache", Group::Apps, "Steam web cache and logs", "The store and library's web cache, logs and crash dumps.", paths(&[steam.join(r"appcache\httpcache"), p.local.join(r"Steam\htmlcache"), steam.join("logs"), steam.join("dumps")], &[])).close(&["steam.exe", "steamwebhelper.exe"], "Steam"));
        }
    }
    let epic = p.local.join(r"EpicGamesLauncher\Saved");
    if epic.is_dir() {
        out.push(Rule::new("epic-cache", Group::Apps, "Epic Games Launcher cache and logs", "The launcher's web cache and logs.", paths(&[epic.join("Logs")], &[epic.join("webcache*")])).close(&["EpicGamesLauncher.exe"], "the Epic Games Launcher"));
    }
    let discord = p.roaming.join("discord");
    if discord.is_dir() {
        out.push(Rule::new("discord-cache", Group::Apps, "Discord cache", "Images, videos and scripts Discord saved. Your messages live online.", paths(&[discord.join("Cache"), discord.join("Code Cache"), discord.join("GPUCache")], &[])).close(&["Discord.exe"], "Discord"));
    }
    let spotify = p.local.join(r"Spotify\Data");
    if spotify.is_dir() {
        out.push(Rule::new("spotify-cache", Group::Apps, "Spotify cache", "Songs Spotify keeps for quick replays.", paths(&[spotify], &[])).optional().risk(Risk::Moderate).note("Spotify can keep downloaded songs here too; they'd download again. Spotify's Settings › Storage can clear just the cache.").close(&["Spotify.exe"], "Spotify"));
    }

    // Developer caches.
    let npm = p.local.join("npm-cache");
    if npm.is_dir() {
        out.push(Rule::new("npm-cache", Group::Dev, "npm cache", "Packages npm downloaded before. It downloads them again when needed.", paths(&[npm], &[])).optional());
    }
    let yarn = p.local.join(r"Yarn\Cache");
    if yarn.is_dir() {
        out.push(Rule::new("yarn-cache", Group::Dev, "Yarn cache", "Packages Yarn downloaded before.", paths(&[yarn], &[])).optional());
    }
    let pip = p.local.join(r"pip\cache");
    if pip.is_dir() {
        out.push(Rule::new("pip-cache", Group::Dev, "pip cache", "Python packages pip downloaded before.", paths(&[pip], &[])).optional());
    }
    let reg = p.cargo_home.join("registry");
    if reg.is_dir() {
        out.push(Rule::new("cargo-cache", Group::Dev, "Cargo download cache", "Downloaded crates and their unpacked sources. Your next build downloads what it needs again.", paths(&[reg.join("cache"), reg.join("src"), p.cargo_home.join(r"git\checkouts")], &[])).optional().close(&["cargo.exe"], "Cargo builds"));
    }
    out.push(
        Rule::new("stale-targets", Group::Dev, "Old Rust build folders", "target folders in your projects that haven't been built for 30 days. cargo build recreates them.", How::StaleTargets { roots: vec![p.profile.clone()], days: 30 })
            .optional()
            .note("Only looks in your user folder; projects aren't touched, only their target folders."),
    );

    // Advanced.
    let old: Vec<PathBuf> = ["Windows.old", "$Windows.~BT", "$Windows.~WS"].iter().map(|d| p.system_drive.join(d)).collect();
    if old.iter().any(|d| d.is_dir()) {
        out.push(Rule::new("windows-old", Group::Advanced, "Previous Windows installation", "Windows.old and the upgrade's setup files. Often 10–30 GB.", How::WindowsOld(old)).optional().admin().risk(Risk::Advanced).note("You can't go back to the previous version of Windows afterwards. Check Windows.old\\Users for anything you still need first."));
    }
    out.push(Rule::new("component-store", Group::Advanced, "Windows component store (DISM)", "Removes old versions of Windows components that updates replaced, using DISM. Can take several minutes.", How::ComponentStore).optional().admin().risk(Risk::Moderate).note("Updates installed before this can no longer be uninstalled."));
    out
}

/// A rule measured: what cleaning it would remove.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub id: String,
    pub bytes: u64,
    pub files: u64,
    /// What will be deleted (None for the Recycle Bin and DISM).
    pub plan: Option<Plan>,
    /// The size isn't known yet (DISM before its analysis).
    pub unknown: bool,
    pub info: Option<String>,
}

/// Measures one rule. Reads only.
pub fn scan(rule: &Rule, guard: &Guard, cancel: &dyn Fn() -> bool) -> Found {
    let mut f = Found { id: rule.id.clone(), ..Default::default() };
    match &rule.how {
        How::Paths { contents, whole, min_age_hours } => {
            let targets = expand_targets(contents, whole, *min_age_hours);
            let plan = delete::plan(&targets, guard, Mode::Permanent, cancel);
            f.bytes = plan.total_bytes();
            f.files = plan.total_files();
            f.plan = Some(plan);
        }
        How::WindowsOld(dirs) => {
            let targets: Vec<Target> = dirs.iter().filter(|d| d.exists()).map(Target::auto).collect();
            let plan = delete::plan(&targets, guard, Mode::Permanent, cancel);
            f.bytes = plan.total_bytes();
            f.files = plan.total_files();
            f.plan = Some(plan);
        }
        How::StaleTargets { roots, days } => {
            let now = SystemTime::now();
            let targets: Vec<Target> = roots.iter().flat_map(|r| stale_targets(r, *days, now, cancel)).map(Target::auto).collect();
            let plan = delete::plan(&targets, guard, Mode::Permanent, cancel);
            f.bytes = plan.total_bytes();
            f.files = plan.total_files();
            f.plan = Some(plan);
        }
        How::RecycleBin => {
            let (bytes, items) = recycle_bin_size();
            f.bytes = bytes;
            f.files = items;
        }
        How::ComponentStore => {
            f.unknown = true;
            f.info = Some("Size unknown until analysed (DISM takes a minute or two)".into());
        }
    }
    f
}

/// The concrete files and folders a rule's paths cover.
pub fn expand_targets(contents: &[PathBuf], whole: &[PathBuf], min_age_hours: u64) -> Vec<Target> {
    let cutoff = (min_age_hours > 0).then(|| SystemTime::now() - Duration::from_secs(min_age_hours * 3600));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut add = |p: PathBuf, out: &mut Vec<Target>| {
        if let Some(c) = cutoff {
            let fresh = std::fs::symlink_metadata(&p).and_then(|m| m.modified()).map(|t| t > c).unwrap_or(true);
            if fresh {
                return;
            }
        }
        if seen.insert(p.to_string_lossy().to_lowercase()) {
            out.push(Target::auto(p));
        }
    };
    for g in contents {
        for dir in glob(g) {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    add(e.path(), &mut out);
                }
            }
        }
    }
    for g in whole {
        for p in glob(g) {
            add(p, &mut out);
        }
    }
    out
}

/// Paths matching a pattern where any component may contain `*`. Doesn't
/// follow links when expanding.
pub fn glob(pattern: &Path) -> Vec<PathBuf> {
    let mut base = PathBuf::new();
    let mut rest = Vec::new();
    for c in pattern.components() {
        let s = c.as_os_str().to_string_lossy();
        if rest.is_empty() && !s.contains('*') {
            base.push(c);
        } else {
            rest.push(s.to_string());
        }
    }
    if rest.is_empty() {
        return if std::fs::symlink_metadata(&base).is_ok() { vec![base] } else { vec![] };
    }
    let mut cur = vec![base];
    for part in rest {
        let mut next = Vec::new();
        for dir in cur {
            if part.contains('*') {
                let Ok(rd) = std::fs::read_dir(&dir) else { continue };
                for e in rd.flatten() {
                    if wild_match(&part, &e.file_name().to_string_lossy()) {
                        next.push(e.path());
                    }
                }
            } else {
                let p = dir.join(&part);
                if std::fs::symlink_metadata(&p).is_ok() {
                    next.push(p);
                }
            }
        }
        cur = next;
    }
    cur.sort();
    cur
}

/// `*` matches any run of characters; case-insensitive.
pub fn wild_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ni;
        } else if pi < p.len() && p[pi] == n[ni] {
            pi += 1;
            ni += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Folders never searched for projects.
const SKIP_DIRS: [&str; 6] = ["appdata", "node_modules", "onedrive", "scoop", "go", "anaconda3"];

/// Rust `target` folders below `root` whose newest build output is older than `days`.
pub fn stale_targets(root: &Path, days: u64, now: SystemTime, cancel: &dyn Fn() -> bool) -> Vec<PathBuf> {
    let cutoff = now - Duration::from_secs(days * 86_400);
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0u32)];
    while let Some((dir, depth)) = stack.pop() {
        if cancel() {
            break;
        }
        let target = dir.join("target");
        if dir.join("Cargo.toml").is_file() && target.is_dir() && newest_build(&target).is_some_and(|t| t < cutoff) {
            out.push(target.clone());
        }
        if depth >= 6 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.starts_with('.') || name == "target" || SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            if let Ok(m) = e.metadata() {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 0x400 != 0 {
                    continue; // junction
                }
            }
            stack.push((e.path(), depth + 1));
        }
    }
    out.sort();
    out
}

/// When something was last built into a target folder: the newest entry in
/// it or one level down (debug/, release/ and their outputs).
fn newest_build(target: &Path) -> Option<SystemTime> {
    let mut newest = None;
    let mut see = |t: SystemTime| {
        if newest.is_none_or(|n| t > n) {
            newest = Some(t);
        }
    };
    for e in std::fs::read_dir(target).ok()?.flatten() {
        if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
            see(t);
        }
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            if let Ok(rd) = std::fs::read_dir(e.path()) {
                for e2 in rd.flatten() {
                    if let Ok(t) = e2.metadata().and_then(|m| m.modified()) {
                        see(t);
                    }
                }
            }
        }
    }
    newest
}

/// Bytes and items in the Recycle Bin, on every drive.
pub fn recycle_bin_size() -> (u64, u64) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    match unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) } {
        Ok(()) => (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64),
        Err(_) => (0, 0),
    }
}

/// What DISM says about the component store.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoreAnalysis {
    /// "Backups and Disabled Features": roughly what a cleanup can free.
    pub reclaimable: u64,
    pub recommended: bool,
}

/// `DISM /AnalyzeComponentStore` (admin, a minute or two).
pub fn analyse_component_store() -> Result<StoreAnalysis> {
    let o = cmd::run("dism.exe", &["/English", "/Online", "/Cleanup-Image", "/AnalyzeComponentStore"])?;
    if o.code != 0 {
        return Err(crate::Error::Other(format!("DISM couldn't analyse the component store (code {}): {}", o.code, o.stdout.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim())));
    }
    Ok(parse_store_analysis(&o.stdout))
}

pub fn parse_store_analysis(text: &str) -> StoreAnalysis {
    let mut a = StoreAnalysis::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("Backups and Disabled Features") {
            a.reclaimable = parse_size(v).unwrap_or(0);
        } else if k.eq_ignore_ascii_case("Component Store Cleanup Recommended") {
            a.recommended = v.eq_ignore_ascii_case("yes");
        }
    }
    a
}

/// "2.37 GB" → bytes.
fn parse_size(s: &str) -> Option<u64> {
    let mut it = s.split_whitespace();
    let n: f64 = it.next()?.replace(',', "").parse().ok()?;
    let mul = match it.next()?.to_ascii_uppercase().as_str() {
        "BYTES" | "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        "TB" => 1024f64.powi(4),
        _ => return None,
    };
    Some((n * mul) as u64)
}

/// What cleaning a rule did.
#[derive(Clone, Debug, Default)]
pub struct Cleaned {
    pub id: String,
    pub bytes: u64,
    pub files: u64,
    /// Files in use and other failures (skipped, not forced).
    pub failed: Vec<(PathBuf, String)>,
    /// Why it wasn't cleaned at all.
    pub skipped: Option<String>,
    pub dry_run: bool,
}

/// Cleans one rule using what [`scan`] found. Paths are checked by the guard
/// again right before each is deleted.
#[allow(clippy::too_many_arguments)]
pub fn clean(
    rule: &Rule,
    found: &Found,
    guard: &Guard,
    elevated: bool,
    running: &HashSet<String>,
    dry_run: bool,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(&str),
) -> Cleaned {
    let mut c = Cleaned { id: rule.id.clone(), dry_run, ..Default::default() };
    if rule.needs_admin && !elevated {
        c.skipped = Some("needs admin".into());
        return c;
    }
    if let Some(app) = rule.blocked_by(running) {
        c.skipped = Some(format!("close {app} first"));
        return c;
    }
    match &rule.how {
        How::Paths { .. } | How::StaleTargets { .. } | How::WindowsOld(_) => {
            let Some(plan) = &found.plan else { return c };
            if let (How::WindowsOld(_), false) = (&rule.how, dry_run) {
                for item in &plan.items {
                    progress(&format!("Taking ownership of {}…", item.path.display()));
                    take_ownership(&item.path);
                }
            }
            let r = delete::execute(plan, guard, dry_run, cancel, &mut |_, _, p| {
                if !p.as_os_str().is_empty() {
                    progress(&p.display().to_string());
                }
            });
            c.bytes = r.bytes;
            c.files = r.files;
            c.failed = r.failed;
            c.failed.extend(r.blocked);
            if r.cancelled {
                c.skipped = Some("cancelled".into());
            }
        }
        How::RecycleBin => {
            if dry_run {
                c.bytes = found.bytes;
                c.files = found.files;
            } else {
                progress("Emptying the Recycle Bin…");
                let (before, items) = recycle_bin_size();
                match empty_recycle_bin() {
                    Ok(()) => {
                        let (after, left) = recycle_bin_size();
                        c.bytes = before.saturating_sub(after);
                        c.files = items.saturating_sub(left);
                    }
                    Err(e) => c.skipped = Some(e.to_string()),
                }
            }
        }
        How::ComponentStore => {
            if dry_run {
                c.skipped = Some("dry run: DISM wasn't started".into());
            } else {
                progress("DISM is cleaning up the component store (this takes a few minutes)…");
                let before = free_space(guard_drive());
                match cmd::run("dism.exe", &["/English", "/Online", "/Cleanup-Image", "/StartComponentCleanup"]) {
                    Ok(o) if o.code == 0 => c.bytes = free_space(guard_drive()).saturating_sub(before),
                    Ok(o) => c.skipped = Some(format!("DISM stopped with code {}", o.code)),
                    Err(e) => c.skipped = Some(e.to_string()),
                }
            }
        }
    }
    tracing::info!("clean {}{}: {} bytes, {} files, {} failed, skipped {:?}", rule.id, if dry_run { " (dry run)" } else { "" }, c.bytes, c.files, c.failed.len(), c.skipped);
    c
}

fn guard_drive() -> PathBuf {
    PathBuf::from(format!("{}\\", std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())))
}

fn free_space(root: PathBuf) -> u64 {
    crate::space::drives().into_iter().find(|d| d.root == root).map(|d| d.free).unwrap_or(0)
}

fn empty_recycle_bin() -> Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
    unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) }.map_err(|e| crate::Error::Other(format!("couldn't empty the Recycle Bin: {e}")))
}

/// Windows.old belongs to TrustedInstaller: give Administrators ownership and
/// full control first, so it can be deleted.
fn take_ownership(p: &Path) {
    let s = p.to_string_lossy().to_string();
    let _ = cmd::run("takeown.exe", &["/F", &s, "/R", "/A", "/D", "Y"]);
    let _ = cmd::run("icacls.exe", &[&s, "/grant", "*S-1-5-32-544:F", "/T", "/C", "/Q"]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::Locations;
    use crate::testutil::TempDir;
    use std::fs::File;

    fn write(p: &Path, bytes: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![1u8; bytes]).unwrap();
    }

    fn age(p: &Path, hours: u64) {
        let t = SystemTime::now() - Duration::from_secs(hours * 3600);
        File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    fn places(root: &Path) -> Places {
        Places {
            local: root.join(r"Profile\AppData\Local"),
            roaming: root.join(r"Profile\AppData\Roaming"),
            local_low: root.join(r"Profile\AppData\LocalLow"),
            temp: root.join(r"Profile\AppData\Local\Temp"),
            windows: root.join("Windows"),
            program_data: root.join("ProgramData"),
            profile: root.join("Profile"),
            system_drive: root.to_path_buf(),
            steam: None,
            cargo_home: root.join(r"Profile\.cargo"),
        }
    }

    fn guard(root: &Path) -> Guard {
        Guard::new(&Locations {
            windows: root.join("Windows"),
            profile: root.join("Profile"),
            app_data: vec![root.join(r"Profile\AppData\Local"), root.join(r"Profile\AppData\Roaming")],
            personal: vec![root.join(r"Profile\Documents")],
            ..Default::default()
        })
    }

    const NO: &dyn Fn() -> bool = &|| false;

    #[test]
    fn wildcards() {
        assert!(wild_match("thumbcache_*.db", "thumbcache_1024.db"));
        assert!(wild_match("thumbcache_*.db", "THUMBCACHE_idx.DB"));
        assert!(!wild_match("thumbcache_*.db", "thumbcache_1024.db-journal"));
        assert!(wild_match("cookies*", "Cookies-journal"));
        assert!(wild_match("*", "anything"));
        assert!(!wild_match("webcache*", "cache"));
    }

    #[test]
    fn temp_keeps_recent_files_and_the_folder() {
        let d = TempDir::new();
        let p = places(d.path());
        write(&p.temp.join("old.tmp"), 100);
        age(&p.temp.join("old.tmp"), 48);
        write(&p.temp.join("new.tmp"), 7);
        let r = rules(&p).into_iter().find(|r| r.id == "user-temp").unwrap();
        let f = scan(&r, &guard(d.path()), NO);
        assert_eq!((f.bytes, f.files), (100, 1));
        let c = clean(&r, &f, &guard(d.path()), false, &HashSet::new(), false, NO, &mut |_| {});
        assert_eq!(c.bytes, 100);
        assert!(!p.temp.join("old.tmp").exists());
        assert!(p.temp.join("new.tmp").exists(), "changed in the last day: kept");
        assert!(p.temp.is_dir(), "the Temp folder itself stays");
    }

    #[test]
    fn browser_rules_appear_only_when_installed_and_wait_for_the_browser() {
        let d = TempDir::new();
        let p = places(d.path());
        assert!(!rules(&p).iter().any(|r| r.id.starts_with("brave")));
        let ud = p.local.join(r"BraveSoftware\Brave-Browser\User Data");
        write(&ud.join(r"Default\Cache\Cache_Data\f_000001"), 500);
        write(&ud.join(r"Profile 1\Code Cache\js\x"), 20);
        write(&ud.join(r"Default\Network\Cookies"), 30);
        write(&ud.join(r"Default\History"), 40);
        write(&ud.join(r"Default\Bookmarks"), 9);
        write(&ud.join(r"Default\Login Data"), 9);
        let all = rules(&p);
        let cache = all.iter().find(|r| r.id == "brave-cache").unwrap();
        let cookies = all.iter().find(|r| r.id == "brave-cookies").unwrap();
        let history = all.iter().find(|r| r.id == "brave-history").unwrap();
        assert!(cache.recommended && !cookies.recommended && cookies.private_data && history.private_data);
        let g = guard(d.path());
        assert_eq!(scan(cache, &g, NO).bytes, 520);
        assert_eq!(scan(cookies, &g, NO).bytes, 30);
        assert_eq!(scan(history, &g, NO).bytes, 40);

        // Brave is open: nothing happens.
        let running: HashSet<String> = ["brave.exe".to_string()].into();
        let f = scan(cookies, &g, NO);
        let c = clean(cookies, &f, &g, false, &running, false, NO, &mut |_| {});
        assert_eq!(c.skipped.as_deref(), Some("close Brave first"));
        assert!(ud.join(r"Default\Network\Cookies").exists());

        // Closed: only the cookies go; bookmarks and passwords stay.
        let c = clean(cookies, &f, &g, false, &HashSet::new(), false, NO, &mut |_| {});
        assert_eq!(c.bytes, 30);
        assert!(!ud.join(r"Default\Network\Cookies").exists());
        assert!(ud.join(r"Default\Bookmarks").exists() && ud.join(r"Default\Login Data").exists() && ud.join(r"Default\History").exists());
    }

    #[test]
    fn admin_rules_wait_for_admin_and_dry_run_deletes_nothing() {
        let d = TempDir::new();
        let p = places(d.path());
        write(&p.windows.join(r"SoftwareDistribution\Download\abc\x.cab"), 64);
        let g = guard(d.path());
        let r = rules(&p).into_iter().find(|r| r.id == "update-cache").unwrap();
        let f = scan(&r, &g, NO);
        assert_eq!(f.bytes, 64);
        let c = clean(&r, &f, &g, false, &HashSet::new(), false, NO, &mut |_| {});
        assert_eq!(c.skipped.as_deref(), Some("needs admin"));
        let c = clean(&r, &f, &g, true, &HashSet::new(), true, NO, &mut |_| {});
        assert_eq!(c.bytes, 64);
        assert!(p.windows.join(r"SoftwareDistribution\Download\abc\x.cab").exists());
    }

    #[test]
    fn nothing_outside_the_rules_is_touched() {
        // A junction inside Temp pointing at precious data: removed, not followed.
        let d = TempDir::new();
        let p = places(d.path());
        let precious = d.path().join(r"Profile\Documents\thesis.docx");
        write(&precious, 10);
        write(&p.temp.join("x.tmp"), 1);
        let link = p.temp.join("docs-link");
        let ok = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &link.to_string_lossy(), &d.path().join(r"Profile\Documents").to_string_lossy()]).output().map(|o| o.status.success()).unwrap_or(false);
        let r = Rule::new("t", Group::System, "t", "t", paths(std::slice::from_ref(&p.temp), &[]));
        let g = guard(d.path());
        let f = scan(&r, &g, NO);
        let c = clean(&r, &f, &g, false, &HashSet::new(), false, NO, &mut |_| {});
        assert!(precious.exists(), "the junction's target survives");
        if ok {
            // It points into Documents, so the guard refuses it outright.
            assert!(f.plan.as_ref().unwrap().blocked.iter().any(|(p, _)| p == &link));
            assert!(!p.temp.join("x.tmp").exists() && c.files == 1);
        }
    }

    #[test]
    fn stale_target_folders() {
        let d = TempDir::new();
        let root = d.path();
        for (proj, hours) in [("old", 24 * 60), ("fresh", 1)] {
            let dir = root.join(r"Desktop\code").join(proj);
            write(&dir.join("Cargo.toml"), 5);
            write(&dir.join(r"target\debug\app.exe"), 100);
            write(&dir.join(r"target\CACHEDIR.TAG"), 1);
            age(&dir.join(r"target\debug\app.exe"), hours);
            age(&dir.join(r"target\CACHEDIR.TAG"), hours);
        }
        // Folder times count too and these were just created, so look from 40 days ahead.
        let now = SystemTime::now() + Duration::from_secs(40 * 86_400);
        let found = stale_targets(root, 30, now, NO);
        assert_eq!(found.len(), 2, "both look old from 40 days in the future: {found:?}");
        let found = stale_targets(root, 30, SystemTime::now(), NO);
        assert!(found.is_empty(), "just built: {found:?}");
        // A folder called target with no Cargo.toml is ignored.
        write(&root.join(r"Desktop\notes\target\a.txt"), 1);
        let found = stale_targets(root, 30, now, NO);
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn dism_analysis() {
        let text = "Component Store (WinSxS) information:\n\nWindows Explorer Reported Size of Component Store : 7.12 GB\n\nActual Size of Component Store : 6.93 GB\n\n    Shared with Windows : 4.60 GB\n    Backups and Disabled Features : 2.21 GB\n    Cache and Temporary Data :  0 bytes\n\nNumber of Reclaimable Packages : 3\nComponent Store Cleanup Recommended : Yes\n";
        let a = parse_store_analysis(text);
        assert!(a.recommended);
        assert_eq!(a.reclaimable, (2.21 * 1024.0 * 1024.0 * 1024.0) as u64);
    }

    #[test]
    fn real_rules_are_guarded() {
        // Every path the real rules would clean passes the real guard, and
        // nothing is deleted: scans only read.
        let p = Places::system();
        let g = Guard::system();
        for r in rules(&p) {
            if let How::Paths { contents, whole, min_age_hours } = &r.how {
                for t in expand_targets(contents, whole, *min_age_hours).iter().take(50) {
                    if let Err(e) = g.check(&t.path, t.intent) {
                        assert!(e.contains("links to"), "{} would be blocked for {}: {e}", t.path.display(), r.id);
                    }
                }
            }
        }
    }
}
