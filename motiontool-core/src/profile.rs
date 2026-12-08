//! Profiles: the apps, tweaks and settings for a PC in one TOML file, so a
//! freshly installed Windows is "download MotionTool → load profile → go".
//!
//! A profile can sit next to MotionTool.exe or on a USB stick
//! (`*.motiontool.toml`, found automatically), in MotionTool's data folder, or
//! in a GitHub gist (loaded by link or id). Nothing in a profile runs code of
//! its own: apps come from the catalogue (or are winget ids, checked like any
//! custom app), tweaks from `tweaks.toml`, and every step is shown for review
//! before the wizard runs it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::apps::catalogue::valid_winget_id;
use crate::apps::{AppEntry, Catalogue};
use crate::{paths, power, Error, Result};

/// Profiles end in this, so they're easy to spot on a USB stick.
pub const EXT: &str = ".motiontool.toml";
/// The largest profile MotionTool reads (they're a few KB).
const MAX_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// yyyy-mm-dd
    #[serde(skip_serializing_if = "String::is_empty")]
    pub created: String,
    pub steps: Steps,
    #[serde(skip_serializing_if = "is_default")]
    pub runtimes: Runtimes,
    pub apps: Apps,
    pub optimise: Optimise,
    #[serde(skip_serializing_if = "is_default")]
    pub clean: Clean,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub look: Option<Look>,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            name: "My PC".into(),
            description: String::new(),
            created: String::new(),
            steps: Steps::default(),
            runtimes: Runtimes::default(),
            apps: Apps::default(),
            optimise: Optimise::default(),
            clean: Clean::default(),
            look: None,
        }
    }
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Which wizard steps run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Steps {
    pub restore_point: bool,
    pub runtimes: bool,
    pub apps: bool,
    pub optimise: bool,
    pub clean: bool,
}

impl Default for Steps {
    fn default() -> Self {
        Steps { restore_point: true, runtimes: true, apps: true, optimise: true, clean: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Runtimes {
    /// Runtimes to leave out (ids from [`crate::fresh::RUNTIMES`]). Missing
    /// ones are installed, ones already there are skipped.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Apps {
    /// Catalogue ids (`motiontool-cli apps list`).
    pub install: Vec<String>,
    /// Apps that aren't in the catalogue: winget packages only.
    #[serde(rename = "custom", skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<CustomApp>,
}

/// An app from your own list. Only winget packages travel in a profile: a
/// profile never carries a download link that would run on the next PC.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomApp {
    pub id: String,
    pub name: String,
    pub winget: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Optimise {
    /// A recommended selection from tweaks.toml ("standard", "max-fps"…),
    /// added to `tweaks`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Tweak ids (`motiontool-cli tweaks list`).
    pub tweaks: Vec<String>,
    /// "gaming", "ultimate", "high" or "balanced".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power: Option<String>,
    /// A DNS provider id ("cloudflare", "quad9"…) or "auto".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<String>,
    /// Windows Update: "default", "security" or "off".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updates: Option<String>,
    /// "recommended" applies the curated service advice; "none" leaves services alone.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub services: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clean {
    /// Cleaner item ids. Left out: the Cleaner's Recommended items.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<String>>,
}

/// MotionTool's own look, so a new PC feels the same.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub theme: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
}

pub const POWER_PLANS: [&str; 4] = ["gaming", "ultimate", "high", "balanced"];
pub const UPDATE_MODES: [&str; 3] = ["default", "security", "off"];

impl Profile {
    pub fn parse(text: &str, from: &str) -> Result<Profile> {
        if text.len() > MAX_BYTES {
            return Err(Error::Other(format!("{from} is too big to be a profile")));
        }
        toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| Error::Parse { file: from.into(), msg: e.to_string() })
    }

    pub fn to_toml(&self) -> String {
        let body = toml::to_string_pretty(self).unwrap_or_default();
        format!(
            "# MotionTool profile. Load it in MotionTool › Fresh Install, or run:\n#   motiontool-cli profile run this-file{EXT}\n# Format: see the README (\"Profiles\").\n\n{body}"
        )
    }

    pub fn load(path: &Path) -> Result<Profile> {
        let meta = std::fs::metadata(path)?;
        if meta.len() as usize > MAX_BYTES {
            return Err(Error::Other(format!("{} is too big to be a profile", path.display())));
        }
        Profile::parse(&paths::read_text(path)?, &path.display().to_string())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        paths::write_atomic(path, self.to_toml().as_bytes())?;
        Ok(())
    }

    /// The tweaks to apply: the preset's, then the listed ones, then the
    /// Windows Update mode, without repeats.
    pub fn tweak_ids(&self, cat: &crate::tweaks::Catalogue) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |id: &str| {
            if !out.iter().any(|o| o == id) {
                out.push(id.to_string());
            }
        };
        if let Some(p) = self.optimise.preset.as_deref().and_then(|p| cat.preset(p)) {
            p.tweaks.iter().for_each(|t| add(t));
        }
        self.optimise.tweaks.iter().for_each(|t| add(t));
        match self.optimise.updates.as_deref() {
            Some("security") => add("updates-security"),
            Some("off") => add("updates-off"),
            _ => {}
        }
        // Alternatives: the last one listed wins.
        let mut kept: Vec<String> = Vec::new();
        for id in out.into_iter().rev() {
            let choice = cat.get(&id).and_then(|t| t.choice.clone());
            let clash = choice.as_ref().is_some_and(|c| kept.iter().any(|k| cat.get(k).and_then(|t| t.choice.as_ref()) == Some(c)));
            if !clash {
                kept.push(id);
            }
        }
        kept.reverse();
        kept
    }

    /// The custom apps as catalogue entries.
    pub fn custom_entries(&self) -> Vec<AppEntry> {
        self.apps
            .custom
            .iter()
            .filter(|c| valid_winget_id(&c.winget))
            .map(|c| AppEntry {
                id: c.id.clone(),
                name: c.name.clone(),
                category: "Other".into(),
                description: String::new(),
                open_source: false,
                icon: None,
                homepage: None,
                winget: Some(c.winget.clone()),
                detect_name: None,
                note: None,
                needs_url: false,
                fallback: None,
                custom: true,
            })
            .collect()
    }

    /// The apps to install: catalogue entries first, then custom ones, in the
    /// profile's order, without repeats.
    pub fn app_entries(&self, cat: &Catalogue) -> Vec<AppEntry> {
        let mut out: Vec<AppEntry> = Vec::new();
        for id in &self.apps.install {
            if let Some(a) = cat.get(id) {
                if !out.iter().any(|o| o.id == a.id) {
                    out.push(a.clone());
                }
            }
        }
        for c in self.custom_entries() {
            if !out.iter().any(|o| o.id == c.id || o.winget == c.winget) {
                out.push(c);
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Will be skipped.
    Skipped,
    /// Runs, but read this first.
    Warning,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub severity: Severity,
    pub text: String,
}

/// Everything in a profile this MotionTool doesn't know, or that deserves a
/// warning. Unknown items are skipped when the profile runs, never guessed.
pub fn check(p: &Profile, apps: &Catalogue, tweaks: &crate::tweaks::Catalogue, clean_ids: &[String]) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut skip = |t: String| out.push(Problem { severity: Severity::Skipped, text: t });
    let unknown_apps: Vec<&str> = p.apps.install.iter().filter(|id| apps.get(id).is_none()).map(|s| s.as_str()).collect();
    if !unknown_apps.is_empty() {
        skip(format!("Apps not in this catalogue: {}", unknown_apps.join(", ")));
    }
    for c in &p.apps.custom {
        if !valid_winget_id(&c.winget) {
            skip(format!("{}: \"{}\" isn't a winget package id", c.name, c.winget));
        }
    }
    if let Some(pr) = &p.optimise.preset {
        if tweaks.preset(pr).is_none() {
            skip(format!("No recommended selection called \"{pr}\""));
        }
    }
    let unknown_tweaks: Vec<&str> = p.optimise.tweaks.iter().filter(|id| tweaks.get(id).is_none()).map(|s| s.as_str()).collect();
    if !unknown_tweaks.is_empty() {
        skip(format!("Tweaks this version doesn't have: {}", unknown_tweaks.join(", ")));
    }
    if let Some(pw) = &p.optimise.power {
        if !POWER_PLANS.contains(&pw.as_str()) {
            skip(format!("Power plan \"{pw}\" isn't one of {}", POWER_PLANS.join(", ")));
        }
    }
    if let Some(d) = &p.optimise.dns {
        if d != "auto" && crate::dns::provider(d).is_none() {
            skip(format!("DNS provider \"{d}\" isn't known"));
        }
    }
    if let Some(u) = &p.optimise.updates {
        if !UPDATE_MODES.contains(&u.as_str()) {
            skip(format!("Windows Update mode \"{u}\" isn't one of {}", UPDATE_MODES.join(", ")));
        }
    }
    if !matches!(p.optimise.services.as_str(), "" | "none" | "recommended") {
        skip(format!("services = \"{}\" should be \"recommended\" or \"none\"", p.optimise.services));
    }
    if let Some(items) = &p.clean.items {
        let unknown: Vec<&str> = items.iter().filter(|i| !clean_ids.contains(i)).map(|s| s.as_str()).collect();
        if !unknown.is_empty() {
            skip(format!("Cleaner items this version doesn't have: {}", unknown.join(", ")));
        }
    }
    for id in p.tweak_ids(tweaks) {
        if let Some(t) = tweaks.get(&id) {
            if t.reduces_security {
                out.push(Problem { severity: Severity::Warning, text: format!("\"{}\" lowers security", t.name) });
            }
        }
    }
    out
}

// ------------------------------------------------------------ where profiles come from

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    File(PathBuf),
    /// A GitHub gist id.
    Gist(String),
    /// Any other https address (a raw file).
    Url(String),
}

impl Source {
    /// A path, "gist:<id>", a gist link, or an https link to the file itself.
    pub fn parse(s: &str) -> Source {
        let s = s.trim().trim_matches('"');
        if let Some(id) = gist_id(s) {
            return Source::Gist(id);
        }
        if s.starts_with("https://") {
            return Source::Url(s.to_string());
        }
        Source::File(PathBuf::from(s))
    }

    pub fn label(&self) -> String {
        match self {
            Source::File(p) => p.display().to_string(),
            Source::Gist(id) => format!("gist {id}"),
            Source::Url(u) => u.clone(),
        }
    }
}

/// "gist:abc", "https://gist.github.com/user/abc" or a bare 20–32 hex id.
/// Raw gist links (gist.githubusercontent.com) are left as plain URLs.
pub fn gist_id(s: &str) -> Option<String> {
    let hex = |x: &str| (20..=40).contains(&x.len()) && x.chars().all(|c| c.is_ascii_hexdigit());
    if let Some(rest) = s.strip_prefix("gist:") {
        let id = rest.trim();
        return hex(id).then(|| id.to_lowercase());
    }
    if hex(s) {
        return Some(s.to_lowercase());
    }
    let u = url::Url::parse(s).ok()?;
    if u.scheme() != "https" || u.host_str()? != "gist.github.com" {
        return None;
    }
    let last = u.path_segments()?.rfind(|x| !x.is_empty())?.to_string();
    hex(&last).then(|| last.to_lowercase())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .user_agent(&format!("MotionTool/{}", crate::VERSION))
        .build()
}

fn get_text(url: &str) -> Result<String> {
    let resp = agent().get(url).call().map_err(|e| match e {
        ureq::Error::Status(404, _) => Error::Other("not found (is the gist or link public and correct?)".into()),
        ureq::Error::Status(code, _) => Error::Other(format!("the server answered {code}")),
        ureq::Error::Transport(t) => Error::Other(format!("couldn't connect: {t}")),
    })?;
    let mut body = String::new();
    use std::io::Read;
    resp.into_reader().take(MAX_BYTES as u64 + 1).read_to_string(&mut body)?;
    if body.len() > MAX_BYTES {
        return Err(Error::Other("that file is too big to be a profile".into()));
    }
    Ok(body)
}

/// Picks the profile out of a gist's files (GitHub API JSON).
pub fn pick_from_gist(json: &str) -> Result<(String, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| Error::Parse { file: "gist".into(), msg: e.to_string() })?;
    let files = v.get("files").and_then(|f| f.as_object()).ok_or_else(|| Error::Other("that gist has no files".into()))?;
    let mut list: Vec<&serde_json::Value> = files.values().collect();
    let name = |f: &serde_json::Value| f.get("filename").and_then(|n| n.as_str()).unwrap_or("").to_lowercase();
    list.sort_by_key(|f| (!name(f).ends_with(EXT), !name(f).ends_with(".toml"), name(f)));
    let f = list.first().ok_or_else(|| Error::Other("that gist has no files".into()))?;
    if !name(f).ends_with(".toml") && files.len() > 1 {
        return Err(Error::Other(format!("that gist has no .toml file (name it something{EXT})")));
    }
    let truncated = f.get("truncated").and_then(|t| t.as_bool()).unwrap_or(false);
    let raw = f.get("raw_url").and_then(|r| r.as_str()).map(String::from);
    let content = f.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
    Ok((content, if truncated { raw } else { None }))
}

/// Reads a profile from anywhere it can live.
pub fn fetch(src: &Source) -> Result<Profile> {
    match src {
        Source::File(p) => Profile::load(p),
        Source::Url(u) => {
            if !u.starts_with("https://") {
                return Err(Error::Other("only https links are read".into()));
            }
            Profile::parse(&get_text(u)?, u)
        }
        Source::Gist(id) => {
            let json = get_text(&format!("https://api.github.com/gists/{id}"))?;
            let (content, raw) = pick_from_gist(&json)?;
            let text = match raw {
                Some(r) if r.starts_with("https://gist.githubusercontent.com/") => get_text(&r)?,
                _ => content,
            };
            Profile::parse(&text, &src.label())
        }
    }
}

/// Where saved profiles go.
pub fn saved_dir() -> PathBuf {
    paths::data_dir().join("profiles")
}

/// A file name from a profile name: "Gaming PC" → "gaming-pc.motiontool.toml".
pub fn file_name(name: &str) -> String {
    let mut s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s = s.trim_matches('-');
    format!("{}{EXT}", if s.is_empty() { "profile" } else { s })
}

/// Profiles in a folder (not recursive).
pub fn in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_lowercase().ends_with(EXT)))
        .collect();
    out.sort();
    out
}

/// Profiles found without asking: beside MotionTool.exe, and at the top of
/// (or in a `MotionTool` folder on) every USB stick and other removable drive.
pub fn nearby() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(d);
    }
    for root in removable_roots() {
        dirs.push(root.join("MotionTool"));
        dirs.push(root);
    }
    let mut out = Vec::new();
    for d in dirs {
        for p in in_dir(&d) {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// "E:\" for each removable drive with media in it.
pub fn removable_roots() -> Vec<PathBuf> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    const DRIVE_REMOVABLE: u32 = 2;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
        if unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } == DRIVE_REMOVABLE && Path::new(&root).exists() {
            out.push(PathBuf::from(root));
        }
    }
    out
}

// ------------------------------------------------------------ this PC → a profile

/// What this PC has now, as a profile: catalogue apps that are installed,
/// tweaks that are applied, the power plan, DNS and Windows Update mode, and
/// MotionTool's look. Only reads.
pub fn capture(name: &str, look: Option<Look>, progress: &mut dyn FnMut(&str)) -> Profile {
    use crate::system::WindowsSystem;
    let sys = WindowsSystem;
    let mut p = Profile { name: name.to_string(), created: chrono::Local::now().format("%Y-%m-%d").to_string(), look, ..Default::default() };

    progress("Checking installed apps…");
    let (cat, _) = Catalogue::load();
    let det = crate::apps::detect::detect(&cat);
    for a in &cat.apps {
        if det.installed.contains_key(&a.id) {
            match (&a.custom, &a.winget) {
                (false, _) => p.apps.install.push(a.id.clone()),
                (true, Some(w)) => p.apps.custom.push(CustomApp { id: a.id.clone(), name: a.name.clone(), winget: w.clone() }),
                (true, None) => {}
            }
        }
    }

    progress("Checking tweaks…");
    let tweaks = crate::tweaks::Catalogue::builtin();
    let build = crate::tweaks::windows_build(&sys);
    for t in &tweaks.tweaks {
        if matches!(crate::tweaks::state(&sys, t, build), Ok(crate::tweaks::State::Applied)) {
            match t.id.as_str() {
                "updates-security" => p.optimise.updates = Some("security".into()),
                "updates-off" => p.optimise.updates = Some("off".into()),
                "updates-default" => {}
                _ => p.optimise.tweaks.push(t.id.clone()),
            }
        }
    }

    progress("Checking power plan and DNS…");
    let now = capture_settings();
    p.optimise.power = now.power;
    p.optimise.dns = now.dns;
    p.optimise.services = now.services;
    p
}

/// The power plan, DNS provider and services as a profile would name them
/// (only `power`, `dns` and `services` are filled in).
pub fn capture_settings() -> Optimise {
    use crate::system::WindowsSystem;
    let mut o = Optimise::default();
    if let Ok(plans) = power::list() {
        o.power = plans.iter().find(|s| s.active).and_then(|s| plan_name(&s.guid)).map(String::from);
    }
    if let Ok(adapters) = crate::dns::adapters() {
        if let Some(a) = adapters.iter().find(|a| a.up && a.physical).or_else(|| adapters.iter().find(|a| a.up)) {
            let first = a.static_dns.split([',', ' ']).find(|s| !s.is_empty());
            o.dns = first.and_then(|f| crate::dns::PROVIDERS.iter().find(|pr| pr.servers[0] == f)).map(|pr| pr.id.to_string());
        }
    }
    if let Ok(svcs) = crate::startup::services(&WindowsSystem) {
        if !svcs.is_empty() && svcs.iter().all(|(s, now)| s.wanted(*now).is_none()) {
            o.services = "recommended".into();
        }
    }
    o
}

/// The profile name for a power plan GUID, if it's one a profile can name.
pub fn plan_name(guid: &str) -> Option<&'static str> {
    let g = guid.to_ascii_lowercase();
    match g.as_str() {
        power::MT_GAMING => Some("gaming"),
        power::MT_ULTIMATE | power::ULTIMATE_TEMPLATE => Some("ultimate"),
        power::HIGH_PERFORMANCE => Some("high"),
        _ => None,
    }
}

/// Starting points built from the recommended selections in tweaks.toml.
pub fn starters(tweaks: &crate::tweaks::Catalogue) -> Vec<Profile> {
    let mut out = Vec::new();
    for (preset, name, power) in [("standard", "Standard", None), ("max-fps", "Gaming: Max FPS", Some("gaming")), ("minimal", "Minimal", None)] {
        let Some(pr) = tweaks.preset(preset) else { continue };
        out.push(Profile {
            name: name.into(),
            description: pr.description.clone(),
            optimise: Optimise { preset: Some(preset.into()), power: power.map(String::from), services: "recommended".into(), ..Default::default() },
            ..Default::default()
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tweaks() -> crate::tweaks::Catalogue {
        crate::tweaks::Catalogue::builtin()
    }

    #[test]
    fn round_trip_and_defaults() {
        let mut p = Profile { name: "Gaming PC".into(), ..Default::default() };
        p.apps.install = vec!["brave".into(), "steam".into()];
        p.apps.custom.push(CustomApp { id: "x".into(), name: "X".into(), winget: "Some.App".into() });
        p.optimise.preset = Some("max-fps".into());
        p.optimise.power = Some("gaming".into());
        p.clean.items = Some(vec!["user-temp".into()]);
        let text = p.to_toml();
        assert!(text.starts_with("# MotionTool profile"));
        let back = Profile::parse(&text, "t").unwrap();
        assert_eq!(back, p);

        // A minimal file: every step on, recommended cleaning, nothing else.
        let m = Profile::parse("\u{feff}name = \"Tiny\"\n[apps]\ninstall = [\"vlc\"]\n", "t").unwrap();
        assert!(m.steps.restore_point && m.steps.clean && m.clean.items.is_none());
        assert!(m.optimise.tweaks.is_empty() && m.look.is_none());
        assert!(Profile::parse("name = [", "bad.toml").is_err());
    }

    #[test]
    fn check_reports_what_will_be_skipped() {
        let apps = Catalogue::builtin();
        let t = tweaks();
        let mut p = Profile::default();
        p.apps.install = vec!["brave".into(), "no-such-app".into()];
        p.apps.custom.push(CustomApp { id: "bad".into(), name: "Bad".into(), winget: "not a winget id; rm".into() });
        p.optimise.tweaks = vec!["file-extensions".into(), "made-up".into()];
        p.optimise.power = Some("turbo".into());
        p.optimise.dns = Some("cloudflare".into());
        p.optimise.updates = Some("sometimes".into());
        p.clean.items = Some(vec!["user-temp".into(), "nope".into()]);
        let probs = check(&p, &apps, &t, &["user-temp".to_string()]);
        let all = probs.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join("\n");
        for want in ["no-such-app", "Bad", "made-up", "turbo", "sometimes", "nope"] {
            assert!(all.contains(want), "{want} missing from:\n{all}");
        }
        assert!(!all.contains("brave") && !all.contains("cloudflare") && !all.contains("file-extensions"));
        // Unknown things never become apps or tweaks.
        assert_eq!(p.app_entries(&apps).len(), 1);
        assert!(p.custom_entries().is_empty(), "invalid winget ids are dropped");
    }

    #[test]
    fn tweak_ids_merge_preset_list_and_updates() {
        let t = tweaks();
        let mut p = Profile::default();
        p.optimise.preset = Some("standard".into());
        p.optimise.tweaks = vec!["file-extensions".into()];
        p.optimise.updates = Some("security".into());
        let ids = p.tweak_ids(&t);
        let preset = t.preset("standard").unwrap();
        for id in &preset.tweaks {
            assert!(ids.contains(id));
        }
        assert!(ids.contains(&"file-extensions".to_string()) && ids.contains(&"updates-security".to_string()));
        let mut seen = std::collections::HashSet::new();
        assert!(ids.iter().all(|i| seen.insert(i)), "no repeats");
        // Two alternatives: only the last listed survives.
        p.optimise.updates = None;
        p.optimise.preset = None;
        p.optimise.tweaks = vec!["updates-security".into(), "updates-off".into()];
        assert_eq!(p.tweak_ids(&t), vec!["updates-off".to_string()]);
        // updates = off is flagged.
        p.optimise.tweaks.clear();
        p.optimise.updates = Some("off".into());
        let probs = check(&p, &Catalogue::builtin(), &t, &[]);
        assert!(probs.iter().any(|x| x.severity == Severity::Warning));
    }

    #[test]
    fn sources_and_gist_ids() {
        let id = "aa5a315d61ae9438b18d";
        assert_eq!(Source::parse(&format!("gist:{id}")), Source::Gist(id.into()));
        assert_eq!(Source::parse(&format!("https://gist.github.com/someone/{id}")), Source::Gist(id.into()));
        assert_eq!(Source::parse(id), Source::Gist(id.into()));
        let raw = format!("https://gist.githubusercontent.com/someone/{id}/raw/pc.motiontool.toml");
        assert_eq!(Source::parse(&raw), Source::Url(raw.clone()));
        assert_eq!(Source::parse(r"E:\gaming.motiontool.toml"), Source::File(PathBuf::from(r"E:\gaming.motiontool.toml")));
        assert_eq!(gist_id("http://gist.github.com/x/aa5a315d61ae9438b18d"), None, "https only");
        assert_eq!(gist_id("https://evil.example/aa5a315d61ae9438b18d"), None);
        assert_eq!(gist_id("gist:not-hex"), None);
    }

    #[test]
    fn picks_the_profile_file_from_a_gist() {
        let json = r#"{"files":{
            "notes.md":{"filename":"notes.md","content":"hi","truncated":false},
            "pc.motiontool.toml":{"filename":"pc.motiontool.toml","content":"name = \"PC\"","truncated":false,"raw_url":"https://gist.githubusercontent.com/x/raw/pc"}
        }}"#;
        let (c, raw) = pick_from_gist(json).unwrap();
        assert_eq!(c, "name = \"PC\"");
        assert!(raw.is_none());
        let trunc = r#"{"files":{"a.toml":{"filename":"a.toml","content":"","truncated":true,"raw_url":"https://gist.githubusercontent.com/x/raw/a"}}}"#;
        assert_eq!(pick_from_gist(trunc).unwrap().1.as_deref(), Some("https://gist.githubusercontent.com/x/raw/a"));
        assert!(pick_from_gist(r#"{"files":{"a.md":{"filename":"a.md"},"b.txt":{"filename":"b.txt"}}}"#).is_err());
        assert!(pick_from_gist("{}").is_err());
    }

    #[test]
    fn files_names_and_folders() {
        assert_eq!(file_name("Gaming PC!"), "gaming-pc.motiontool.toml");
        assert_eq!(file_name("  "), "profile.motiontool.toml");
        let d = std::env::temp_dir().join(format!("mt-prof-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = Profile { name: "A".into(), ..Default::default() };
        p.save(&d.join("a.motiontool.toml")).unwrap();
        std::fs::write(d.join("other.toml"), "x").unwrap();
        let found = in_dir(&d);
        assert_eq!(found, vec![d.join("a.motiontool.toml")]);
        assert_eq!(Profile::load(&found[0]).unwrap(), p);
        std::fs::write(d.join("huge.motiontool.toml"), vec![b'#'; MAX_BYTES + 10]).unwrap();
        assert!(Profile::load(&d.join("huge.motiontool.toml")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn starters_come_from_presets() {
        let s = starters(&tweaks());
        assert!(s.iter().any(|p| p.optimise.preset.as_deref() == Some("max-fps") && p.optimise.power.as_deref() == Some("gaming")));
        for p in &s {
            assert!(!p.tweak_ids(&tweaks()).is_empty());
            assert!(check(p, &Catalogue::builtin(), &tweaks(), &[]).iter().all(|x| x.severity != Severity::Skipped));
        }
    }
}
