//! Tweaks: named, described sets of registry / service / scheduled-task
//! changes from `tweaks.toml` (built into the exe).
//!
//! Each tweak applies as its own history entry (`source = "tweak:<id>"`), so
//! any one of them can be undone later, whatever else was applied with it.
//! A tweak's state is read from the PC itself, so tweaks applied by hand or
//! by another tool show as applied too.

use serde::Deserialize;

use crate::history::{Action, ApplyOutcome, Engine, History, UndoOutcome};
use crate::meta::{Evidence, ItemMeta, Risk};
use crate::system::{Hive, Knob, RegValue, StartType, System};
use crate::{Error, Result};

const BUILTIN: &str = include_str!("../tweaks.toml");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Essential,
    Advanced,
    Gaming,
    Preferences,
    /// Windows Update modes (shown on their own, one at a time).
    Updates,
    /// Windows optional features and boot options.
    Features,
}

impl Group {
    pub const ALL: [Group; 6] = [
        Group::Essential,
        Group::Advanced,
        Group::Gaming,
        Group::Preferences,
        Group::Updates,
        Group::Features,
    ];
    /// The groups shown as tabs on the Tweaks page.
    pub const TABS: [Group; 4] = [
        Group::Essential,
        Group::Advanced,
        Group::Gaming,
        Group::Preferences,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Group::Essential => "Essential",
            Group::Advanced => "Advanced",
            Group::Gaming => "Gaming",
            Group::Preferences => "Preferences",
            Group::Updates => "Updates",
            Group::Features => "Features",
        }
    }
    pub fn blurb(self) -> &'static str {
        match self {
            Group::Essential => "Privacy and clutter fixes that are safe on any PC.",
            Group::Advanced => "Real trade-offs. Read each one; some lower security or break features.",
            Group::Gaming => "Latency and FPS settings. Evidence for each is marked honestly: many popular gaming tweaks do little on a modern PC.",
            Group::Preferences => "How Windows looks and behaves. Purely taste.",
            Group::Updates => "How Windows Update behaves.",
            Group::Features => "Optional parts of Windows, and boot options.",
        }
    }
}

/// When the change is seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applies {
    #[default]
    Now,
    /// After Explorer restarts (MotionTool offers to do it).
    Explorer,
    SignOut,
    Restart,
}

impl Applies {
    pub fn label(self) -> Option<&'static str> {
        match self {
            Applies::Now => None,
            Applies::Explorer => Some("Restarts Explorer"),
            Applies::SignOut => Some("Sign out to apply"),
            Applies::Restart => Some("Restart to apply"),
        }
    }
}

/// One step as written in tweaks.toml. Exactly one of `reg`, `service`,
/// `task`, `hibernate`, `power`, `bcd` or `feature`.
///
/// A `reg` path may contain `{interface}` (each network interface with an
/// address) or `{gpu}` (each display adapter's device key); the step then
/// applies to every match on this PC.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawStep {
    /// `HKLM\SOFTWARE\…` (hive first).
    pub reg: Option<String>,
    /// Value name; "" is the key's (Default) value.
    pub name: Option<String>,
    pub dword: Option<u32>,
    pub sz: Option<String>,
    /// Delete the value instead of setting it.
    #[serde(default)]
    pub delete: bool,
    pub service: Option<String>,
    pub start: Option<StartType>,
    pub task: Option<String>,
    /// For `task` and `feature`.
    pub enabled: Option<bool>,
    /// Hibernation on or off.
    pub hibernate: Option<bool>,
    /// `subgroup-guid/setting-guid` on the active power plan, with `value`.
    pub power: Option<String>,
    pub value: Option<u32>,
    /// A boot option on the current entry, with `bcd_value` (or `delete = true`).
    pub bcd: Option<String>,
    pub bcd_value: Option<String>,
    /// A Windows optional feature (DISM name), with `enabled`.
    pub feature: Option<String>,
}

impl RawStep {
    pub fn to_action(&self) -> std::result::Result<Action, String> {
        let kinds = [
            self.reg.is_some(),
            self.service.is_some(),
            self.task.is_some(),
            self.hibernate.is_some(),
            self.power.is_some(),
            self.bcd.is_some(),
            self.feature.is_some(),
        ];
        if kinds.iter().filter(|k| **k).count() != 1 {
            return Err("each step needs exactly one of reg, service, task, hibernate, power, bcd or feature".into());
        }
        if let Some(on) = self.hibernate {
            return Ok(Action::Setting {
                knob: Knob::Hibernate,
                value: if on { "on" } else { "off" }.into(),
            });
        }
        if let Some(p) = &self.power {
            let (subgroup, setting) = p
                .split_once('/')
                .ok_or_else(|| format!("power \"{p}\": use subgroup-guid/setting-guid"))?;
            let value = self
                .value
                .ok_or_else(|| format!("power {p}: needs value"))?;
            return Ok(Action::Setting {
                knob: Knob::Power {
                    subgroup: subgroup.to_ascii_lowercase(),
                    setting: setting.to_ascii_lowercase(),
                },
                value: value.to_string(),
            });
        }
        if let Some(name) = &self.bcd {
            let value = match (&self.bcd_value, self.delete) {
                (Some(v), false) => v.clone(),
                (None, true) => String::new(),
                _ => return Err(format!("bcd {name}: give bcd_value or delete = true")),
            };
            return Ok(Action::Setting {
                knob: Knob::Bcd { name: name.clone() },
                value,
            });
        }
        if let Some(name) = &self.feature {
            let on = self
                .enabled
                .ok_or_else(|| format!("feature {name}: needs enabled"))?;
            return Ok(Action::Setting {
                knob: Knob::Feature { name: name.clone() },
                value: if on { "on" } else { "off" }.into(),
            });
        }
        match (&self.reg, &self.service, &self.task) {
            (Some(path), None, None) => {
                let (h, key) = path
                    .split_once('\\')
                    .ok_or_else(|| format!("\"{path}\": expected HIVE\\key"))?;
                let hive = Hive::parse(h).ok_or_else(|| format!("\"{h}\" isn't a hive"))?;
                let key = key.trim_matches('\\').to_string();
                let name = self
                    .name
                    .clone()
                    .ok_or_else(|| format!("{path}: needs name (\"\" for the default value)"))?;
                if self.delete {
                    return Ok(Action::RegDelete { hive, key, name });
                }
                let value = match (self.dword, &self.sz) {
                    (Some(d), None) => RegValue::Dword(d),
                    (None, Some(s)) => RegValue::Sz(s.clone()),
                    _ => return Err(format!("{path}\\{name}: give exactly one of dword or sz")),
                };
                Ok(Action::RegSet {
                    hive,
                    key,
                    name,
                    value,
                })
            }
            (None, Some(service), None) => {
                let start = self
                    .start
                    .ok_or_else(|| format!("service {service}: needs start"))?;
                Ok(Action::ServiceStart {
                    service: service.clone(),
                    start,
                })
            }
            (None, None, Some(task)) => {
                let enabled = self
                    .enabled
                    .ok_or_else(|| format!("task {task}: needs enabled"))?;
                if !task.starts_with('\\') {
                    return Err(format!("task {task}: use the full path starting with \\"));
                }
                Ok(Action::TaskEnabled {
                    path: task.clone(),
                    enabled,
                })
            }
            _ => Err("each step needs exactly one of reg, service or task".into()),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tweak {
    pub id: String,
    pub name: String,
    pub group: Group,
    pub category: String,
    pub description: String,
    pub risk: Risk,
    #[serde(default)]
    pub reduces_security: bool,
    #[serde(default)]
    pub evidence: Evidence,
    #[serde(default)]
    pub applies: Applies,
    /// Lowest Windows build it applies to (22000 = Windows 11).
    #[serde(default)]
    pub min_build: u32,
    /// Extra caveat shown under the description.
    pub note: Option<String>,
    /// Tweaks with the same choice are alternatives (only one at a time); they
    /// may change the same settings.
    pub choice: Option<String>,
    #[serde(rename = "step")]
    pub steps: Vec<RawStep>,
}

impl Tweak {
    /// The steps as written (placeholders not expanded).
    pub fn actions(&self) -> Vec<Action> {
        self.steps
            .iter()
            .filter_map(|s| s.to_action().ok())
            .collect()
    }

    /// The steps for this PC: `{interface}` and `{gpu}` expanded to every match.
    pub fn actions_on(&self, sys: &dyn System) -> Vec<Action> {
        let mut out = Vec::new();
        for a in self.actions() {
            match &a {
                Action::RegSet { hive, key, .. } | Action::RegDelete { hive, key, .. }
                    if key.contains('{') =>
                {
                    for k in expand(sys, *hive, key) {
                        let mut b = a.clone();
                        if let Action::RegSet { key, .. } | Action::RegDelete { key, .. } = &mut b {
                            *key = k;
                        }
                        out.push(b);
                    }
                }
                _ => out.push(a),
            }
        }
        out
    }

    pub fn source(&self) -> String {
        format!("tweak:{}", self.id)
    }

    pub fn needs_admin(&self) -> bool {
        self.actions().iter().any(Action::needs_admin)
    }

    pub fn meta(&self) -> ItemMeta {
        ItemMeta {
            name: self.name.clone(),
            description: self.description.clone(),
            risk: self.risk,
            reversible: true,
            reduces_security: self.reduces_security,
            evidence: self.evidence,
            requires_reboot: self.applies == Applies::Restart,
        }
    }

    /// Text to search in (lower case).
    pub fn haystack(&self) -> String {
        format!(
            "{} {} {} {}",
            self.name, self.category, self.description, self.id
        )
        .to_lowercase()
    }
}

/// A named selection of tweaks ("Standard", "Max FPS"…). Choosing one only
/// ticks its tweaks; the usual preview comes before anything changes.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub tweaks: Vec<String>,
}

const IFACES: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
const DISPLAY_CLASS: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";

/// `{interface}` / `{gpu}` in a key path → the matching keys on this PC.
fn expand(sys: &dyn System, hive: Hive, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    if key.contains("{interface}") {
        for g in sys.subkeys(hive, IFACES).unwrap_or_default() {
            let k = format!(r"{IFACES}\{g}");
            let has_ip = |name: &str| match sys.get_value(hive, &k, name).ok().flatten() {
                Some(RegValue::Sz(s)) => !s.is_empty() && s != "0.0.0.0",
                Some(RegValue::MultiSz(v)) => v.iter().any(|s| !s.is_empty() && s != "0.0.0.0"),
                _ => false,
            };
            if has_ip("DhcpIPAddress") || has_ip("IPAddress") {
                out.push(key.replace("{interface}", &g));
            }
        }
    } else if key.contains("{gpu}") {
        let pci = r"SYSTEM\CurrentControlSet\Enum\PCI";
        for dev in sys.subkeys(hive, pci).unwrap_or_default() {
            for inst in sys
                .subkeys(hive, &format!(r"{pci}\{dev}"))
                .unwrap_or_default()
            {
                let k = format!(r"{pci}\{dev}\{inst}");
                if let Ok(Some(RegValue::Sz(c))) = sys.get_value(hive, &k, "ClassGUID") {
                    if c.eq_ignore_ascii_case(DISPLAY_CLASS) {
                        out.push(key.replace("{gpu}", &k));
                    }
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    #[serde(rename = "tweak")]
    pub tweaks: Vec<Tweak>,
    #[serde(default, rename = "preset")]
    pub presets: Vec<Preset>,
}

impl Catalogue {
    pub fn parse(text: &str) -> Result<Catalogue> {
        let c: Catalogue =
            toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| Error::Parse {
                file: "tweaks.toml".into(),
                msg: e.to_string(),
            })?;
        let problems = c.validate();
        if let Some(p) = problems.first() {
            return Err(Error::Parse {
                file: "tweaks.toml".into(),
                msg: p.clone(),
            });
        }
        Ok(c)
    }

    pub fn builtin() -> Catalogue {
        Catalogue::parse(BUILTIN).expect("built-in tweaks.toml is valid")
    }

    pub fn get(&self, id: &str) -> Option<&Tweak> {
        self.tweaks.iter().find(|t| t.id == id)
    }

    pub fn in_group(&self, g: Group) -> impl Iterator<Item = &Tweak> {
        self.tweaks.iter().filter(move |t| t.group == g)
    }

    /// Other tweaks that are alternatives to this one.
    pub fn alternatives(&self, id: &str) -> Vec<&Tweak> {
        match self.get(id).and_then(|t| t.choice.as_deref()) {
            Some(c) => self
                .tweaks
                .iter()
                .filter(|t| t.id != id && t.choice.as_deref() == Some(c))
                .collect(),
            None => Vec::new(),
        }
    }

    pub fn preset(&self, id: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.id == id)
    }

    pub fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut targets: std::collections::HashMap<String, String> = Default::default();
        for p in &self.presets {
            for id in &p.tweaks {
                if !self.tweaks.iter().any(|t| &t.id == id) {
                    out.push(format!("preset {}: no tweak \"{id}\"", p.id));
                }
            }
            let mut choices = std::collections::HashSet::new();
            for t in self.tweaks.iter().filter(|t| p.tweaks.contains(&t.id)) {
                if let Some(c) = &t.choice {
                    if !choices.insert(c.clone()) {
                        out.push(format!("preset {}: picks two alternatives for {c}", p.id));
                    }
                }
            }
        }
        for t in &self.tweaks {
            if !seen.insert(t.id.as_str()) {
                out.push(format!("tweak \"{}\" appears twice", t.id));
            }
            if t.steps.is_empty() {
                out.push(format!("{}: has no steps", t.id));
            }
            if t.reduces_security && t.risk != Risk::Advanced {
                out.push(format!("{}: lowers security, so it must be Advanced", t.id));
            }
            for s in &t.steps {
                match s.to_action() {
                    Ok(a) => {
                        // Two tweaks setting the same thing would fight over undo.
                        if let Some(other) = targets.insert(a.target(), t.id.clone()) {
                            let alternatives = t.choice.is_some()
                                && self.get(&other).and_then(|o| o.choice.as_ref())
                                    == t.choice.as_ref();
                            if other != t.id && !alternatives {
                                out.push(format!("{} and {other} both change {}", t.id, a.label()));
                            }
                        }
                    }
                    Err(e) => out.push(format!("{}: {e}", t.id)),
                }
            }
        }
        out
    }
}

/// Whether a tweak is in effect on this PC right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Applied,
    NotApplied,
    /// Some steps are set, some aren't: (set, of).
    Partly(usize, usize),
    /// Needs a newer Windows, or nothing it changes exists here.
    NotOnThisPc,
    /// Can't be read without admin (boot options, Windows features).
    Unknown,
}

impl State {
    pub fn label(self) -> String {
        match self {
            State::Applied => "Applied".into(),
            State::NotApplied => "Not applied".into(),
            State::Partly(a, b) => format!("Partly ({a} of {b})"),
            State::NotOnThisPc => "Not on this PC".into(),
            State::Unknown => "Admin needed to check".into(),
        }
    }
}

/// The Windows build number (26100, 22631, 19045…).
pub fn windows_build(sys: &dyn System) -> u32 {
    match sys.get_value(
        Hive::LocalMachine,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    ) {
        Ok(Some(RegValue::Sz(s))) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// Reads the PC to see whether the tweak is in effect.
pub fn state(sys: &dyn System, t: &Tweak, build: u32) -> Result<State> {
    if build != 0 && build < t.min_build {
        return Ok(State::NotOnThisPc);
    }
    let (mut set, mut total) = (0, 0);
    for a in t.actions_on(sys) {
        let is_set = match &a {
            Action::DesktopLayout { .. } => continue, // never part of a tweak
            Action::Setting { knob, value } => match sys.setting(knob) {
                Err(_) => return Ok(State::Unknown),
                Ok(None) => continue,
                Ok(Some(v)) => knob.matches(&v, value),
            },
            Action::RegSet {
                hive,
                key,
                name,
                value,
            } => sys.get_value(*hive, key, name)?.as_ref() == Some(value),
            Action::RegDelete { hive, key, name } => sys.get_value(*hive, key, name)?.is_none(),
            Action::ServiceStart { service, start } => match sys.service_start(service)? {
                None => continue, // not installed here
                Some(s) => s == *start,
            },
            Action::TaskEnabled { path, enabled } => match sys.task_enabled(path)? {
                None => continue,
                Some(e) => e == *enabled,
            },
        };
        total += 1;
        if is_set {
            set += 1;
        }
    }
    Ok(match (set, total) {
        (_, 0) => State::NotOnThisPc,
        (s, t) if s == t => State::Applied,
        (0, _) => State::NotApplied,
        (s, t) => State::Partly(s, t),
    })
}

/// The newest active history entry that applied this tweak.
pub fn entry_for(hist: &History, id: &str) -> Option<u64> {
    let src = format!("tweak:{id}");
    hist.entries
        .iter()
        .filter(|e| e.is_active() && e.source == src)
        .map(|e| e.id)
        .max()
}

/// Result of applying one tweak.
pub struct Applied {
    pub id: String,
    pub name: String,
    pub outcome: Result<ApplyOutcome>,
}

/// Applies tweaks one by one, each as its own history entry. A failure in one
/// (rolled back by the engine) doesn't stop the rest.
pub fn apply(
    eng: &Engine,
    tweaks: &[&Tweak],
    dry_run: bool,
    mut progress: impl FnMut(usize, &Tweak),
) -> Vec<Applied> {
    tweaks
        .iter()
        .enumerate()
        .map(|(i, t)| {
            progress(i, t);
            Applied {
                id: t.id.clone(),
                name: t.name.clone(),
                outcome: eng.apply(
                    &format!("Tweak: {}", t.name),
                    &t.source(),
                    &t.actions_on(eng.system()),
                    dry_run,
                ),
            }
        })
        .collect()
}

/// Undoes the history entries that applied these tweaks.
pub fn revert(eng: &Engine, ids: &[&str], dry_run: bool) -> Result<UndoOutcome> {
    let hist = eng.load()?;
    let entries: Vec<u64> = ids.iter().filter_map(|id| entry_for(&hist, id)).collect();
    if entries.is_empty() {
        return Err(Error::Other("MotionTool didn't apply these, so there's nothing recorded to undo. Windows' own settings can change them back.".into()));
    }
    eng.undo(&entries, dry_run)
}

/// Restarts Explorer so taskbar / Explorer tweaks show. Windows restarts the
/// shell itself (unelevated) when it ends; we only start it if it didn't.
pub fn restart_explorer() -> Result<()> {
    crate::cmd::run("taskkill.exe", &["/f", "/im", "explorer.exe"])?;
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let o = crate::cmd::run(
            "tasklist.exe",
            &["/fi", "imagename eq explorer.exe", "/fo", "csv", "/nh"],
        )?;
        if o.stdout.to_ascii_lowercase().contains("explorer.exe") {
            return Ok(());
        }
    }
    // Not back after 5 s: start it the normal way.
    crate::cmd::run("cmd.exe", &["/c", "start", "", "explorer.exe"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::MemorySystem;
    use crate::testutil::TempDir;

    #[test]
    fn builtin_tweaks_are_valid() {
        let c = Catalogue::builtin();
        assert!(c.validate().is_empty(), "{:?}", c.validate());
        for g in Group::TABS {
            assert!(c.in_group(g).count() >= 5, "{g:?} has too few tweaks");
        }
        assert_eq!(c.in_group(Group::Updates).count(), 3);
        assert!(c.presets.len() >= 4);
        for t in &c.tweaks {
            assert_eq!(t.actions().len(), t.steps.len(), "{}", t.id);
            assert!(
                t.description.len() > 30,
                "{} needs a real description",
                t.id
            );
        }
    }

    #[test]
    fn bad_steps_are_refused() {
        let bad = |step: &str| {
            let text = format!("[[tweak]]\nid=\"x\"\nname=\"X\"\ngroup=\"essential\"\ncategory=\"Privacy\"\ndescription=\"d\"\nrisk=\"safe\"\n[[tweak.step]]\n{step}\n");
            Catalogue::parse(&text).is_err()
        };
        assert!(bad(r#"reg = 'HKXX\Software\A'
name = "V"
dword = 1"#));
        assert!(bad(r#"reg = 'HKCU\Software\A'
dword = 1"#));
        assert!(bad(r#"reg = 'HKCU\Software\A'
name = "V"
dword = 1
sz = "x""#));
        assert!(bad(r#"service = "DiagTrack""#));
        assert!(bad(r#"task = 'Microsoft\X'
enabled = false"#));
        assert!(bad(r#"reg = 'HKCU\Software\A'
name = "V"
dword = 1
service = "X"
start = "manual""#));
        assert!(!bad(r#"reg = 'HKCU\Software\A'
name = ""
sz = """#));
    }

    fn sample() -> Catalogue {
        Catalogue::parse(
            r#"
[[tweak]]
id = "t1"
name = "Telemetry"
group = "essential"
category = "Privacy"
description = "d"
risk = "safe"
[[tweak.step]]
reg = 'HKLM\SOFTWARE\Policies\Microsoft\Windows\DataCollection'
name = "AllowTelemetry"
dword = 0
[[tweak.step]]
service = "DiagTrack"
start = "disabled"
[[tweak.step]]
task = '\Microsoft\Windows\Gone\Task'
enabled = false

[[tweak]]
id = "w11"
name = "Win 11 only"
group = "preferences"
category = "Taskbar"
description = "d"
risk = "safe"
min_build = 22000
[[tweak.step]]
reg = 'HKCU\Software\X'
name = "TaskbarAl"
dword = 0
"#,
        )
        .unwrap()
    }

    #[test]
    fn state_apply_and_revert_per_tweak() {
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        sys.add_service("DiagTrack", StartType::Automatic);
        let eng = Engine::new(&sys, dir.path().join("h.toml"));
        let c = sample();
        let t1 = c.get("t1").unwrap();
        assert_eq!(state(&sys, t1, 26100).unwrap(), State::NotApplied);
        assert_eq!(
            state(&sys, c.get("w11").unwrap(), 19045).unwrap(),
            State::NotOnThisPc
        );

        sys.set_value(
            Hive::LocalMachine,
            r"SOFTWARE\Policies\Microsoft\Windows\DataCollection",
            "AllowTelemetry",
            &RegValue::Dword(0),
        )
        .unwrap();
        assert_eq!(
            state(&sys, t1, 26100).unwrap(),
            State::Partly(1, 2),
            "missing task doesn't count"
        );

        let done = apply(&eng, &[t1, c.get("w11").unwrap()], false, |_, _| {});
        assert!(done.iter().all(|d| d.outcome.is_ok()));
        assert_eq!(state(&sys, t1, 26100).unwrap(), State::Applied);
        let hist = eng.load().unwrap();
        assert_eq!(hist.entries.len(), 2, "one history entry per tweak");
        assert!(entry_for(&hist, "t1").is_some());

        // Undo just one of them.
        revert(&eng, &["w11"], false).unwrap();
        assert_eq!(
            sys.get_value(Hive::CurrentUser, r"Software\X", "TaskbarAl")
                .unwrap(),
            None
        );
        assert_eq!(state(&sys, t1, 26100).unwrap(), State::Applied);
        revert(&eng, &["t1"], false).unwrap();
        assert_eq!(
            sys.service_start("DiagTrack").unwrap(),
            Some(StartType::Automatic)
        );
        // AllowTelemetry was already 0 before MotionTool, so it stays.
        assert_eq!(state(&sys, t1, 26100).unwrap(), State::Partly(1, 2));
        assert!(
            revert(&eng, &["t1"], false).is_err(),
            "nothing left to undo"
        );
    }

    #[test]
    fn settings_placeholders_and_choices() {
        let c = Catalogue::parse(
            r#"
[[tweak]]
id = "p"
name = "Power"
group = "gaming"
category = "CPU"
description = "d"
risk = "safe"
[[tweak.step]]
power = "sub/set"
value = 0
[[tweak.step]]
hibernate = false
[[tweak.step]]
bcd = "useplatformclock"
delete = true
[[tweak.step]]
reg = 'HKLM\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{interface}'
name = "TCPNoDelay"
dword = 1

[[tweak]]
id = "a"
name = "A"
group = "updates"
category = "U"
description = "d"
risk = "safe"
choice = "u"
[[tweak.step]]
reg = 'HKLM\SOFTWARE\X'
name = "V"
dword = 1

[[tweak]]
id = "b"
name = "B"
group = "updates"
category = "U"
description = "d"
risk = "safe"
choice = "u"
[[tweak.step]]
reg = 'HKLM\SOFTWARE\X'
name = "V"
delete = true

[[preset]]
id = "s"
name = "S"
description = "d"
tweaks = ["p", "a"]
"#,
        )
        .unwrap();
        assert_eq!(
            c.alternatives("a")
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
        assert!(c.alternatives("p").is_empty());

        let dir = TempDir::new();
        let sys = MemorySystem::new();
        let ifaces = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
        sys.set_value(
            Hive::LocalMachine,
            &format!(r"{ifaces}\{{aaa}}"),
            "DhcpIPAddress",
            &RegValue::Sz("192.168.1.5".into()),
        )
        .unwrap();
        sys.set_value(
            Hive::LocalMachine,
            &format!(r"{ifaces}\{{bbb}}"),
            "DhcpIPAddress",
            &RegValue::Sz("0.0.0.0".into()),
        )
        .unwrap();
        let usb = Knob::Power {
            subgroup: "sub".into(),
            setting: "set".into(),
        };
        sys.add_setting(&usb, "1/1@plan");
        sys.add_setting(&Knob::Hibernate, "on");
        sys.add_setting(
            &Knob::Bcd {
                name: "useplatformclock".into(),
            },
            "Yes",
        );
        let p = c.get("p").unwrap();
        assert_eq!(p.actions_on(&sys).len(), 4, "one interface has an address");
        assert_eq!(state(&sys, p, 26100).unwrap(), State::NotApplied);

        let initial = (sys.snapshot(), sys.settings_snapshot());
        let eng = Engine::new(&sys, dir.path().join("h.toml"));
        let done = apply(&eng, &[p], false, |_, _| {});
        assert_eq!(done[0].outcome.as_ref().unwrap().changed, 4);
        assert_eq!(state(&sys, p, 26100).unwrap(), State::Applied);
        assert_eq!(
            sys.setting(&usb).unwrap().unwrap(),
            "0/0@plan",
            "the plan is kept"
        );
        revert(&eng, &["p"], false).unwrap();
        assert_eq!(
            (sys.snapshot(), sys.settings_snapshot()),
            initial,
            "undo puts every setting back"
        );

        // Shared targets are only allowed between alternatives.
        let clash = r#"
[[tweak]]
id = "x"
name = "X"
group = "advanced"
category = "C"
description = "d"
risk = "safe"
[[tweak.step]]
reg = 'HKLM\SOFTWARE\X'
name = "V"
dword = 1
[[tweak]]
id = "y"
name = "Y"
group = "advanced"
category = "C"
description = "d"
risk = "safe"
[[tweak.step]]
reg = 'HKLM\SOFTWARE\X'
name = "V"
dword = 2
"#;
        assert!(Catalogue::parse(clash).is_err());
        assert!(Catalogue::parse(&format!(
            "{clash}\n[[preset]]\nid=\"q\"\nname=\"Q\"\ndescription=\"d\"\ntweaks=[\"nope\"]\n"
        ))
        .is_err());
    }

    /// Read-only: every built-in tweak's state can be read on this PC.
    #[test]
    fn real_pc_states_read() {
        let sys = crate::system::WindowsSystem;
        let build = windows_build(&sys);
        assert!(build > 10000);
        for t in &Catalogue::builtin().tweaks {
            state(&sys, t, build).unwrap_or_else(|e| panic!("{}: {e}", t.id));
        }
    }
}
