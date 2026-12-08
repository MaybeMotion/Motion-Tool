//! What's installed: winget's own list, plus the "Apps & features" names in
//! the registry for apps installed some other way (direct downloads, the
//! vendor's own installer, or before MotionTool).

use std::collections::{HashMap, HashSet};

use super::catalogue::{AppEntry, Catalogue};
use super::winget;
use crate::system::{subkeys, Hive, RegValue, System, WindowsSystem};

const UNINSTALL: [(Hive, &str); 3] = [
    (
        Hive::LocalMachine,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    ),
    (
        Hive::LocalMachine,
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ),
    (
        Hive::CurrentUser,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    ),
];

/// "Apps & features" display names (lower case) → version.
pub fn arp_names() -> HashMap<String, String> {
    let sys = WindowsSystem;
    let mut out = HashMap::new();
    for (hive, root) in UNINSTALL {
        for sub in subkeys(hive, root).unwrap_or_default() {
            let key = format!(r"{root}\{sub}");
            let text = |name: &str| match sys.get_value(hive, &key, name) {
                Ok(Some(RegValue::Sz(s))) | Ok(Some(RegValue::ExpandSz(s))) => Some(s),
                _ => None,
            };
            if let Some(name) = text("DisplayName") {
                if !name.trim().is_empty() {
                    out.insert(
                        name.trim().to_lowercase(),
                        text("DisplayVersion").unwrap_or_default(),
                    );
                }
            }
        }
    }
    out
}

/// What we know about one app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Installed {
    pub version: String,
    /// winget manages it (so Upgrade and Uninstall go through winget).
    pub via_winget: bool,
}

/// All the facts detection gathered.
#[derive(Clone, Debug, Default)]
pub struct Detected {
    pub installed: HashMap<String, Installed>,
    /// app id → newer version available through winget.
    pub updates: HashMap<String, String>,
    /// winget couldn't be asked (missing or failed): only registry results.
    pub winget_problem: Option<String>,
}

/// Matches the catalogue against what's installed.
pub fn detect(cat: &Catalogue) -> Detected {
    let arp = arp_names();
    let (winget_ids, problem) = match winget::installed() {
        Ok(m) => (m, None),
        Err(e) => (HashMap::new(), Some(e.to_string())),
    };
    let mut d = match_up(cat, &winget_ids, &arp);
    d.winget_problem = problem;
    if d.winget_problem.is_none() {
        let ids: Vec<&str> = cat
            .apps
            .iter()
            .filter(|a| d.installed.get(&a.id).is_some_and(|i| i.via_winget))
            .filter_map(|a| a.winget.as_deref())
            .collect();
        if !ids.is_empty() {
            if let Ok(up) = winget::upgrades(&ids) {
                d.updates = up_to_app_ids(cat, &up);
            }
        }
    }
    d
}

/// The matching itself (no I/O), so it can be tested.
pub fn match_up(
    cat: &Catalogue,
    winget_ids: &HashMap<String, String>,
    arp: &HashMap<String, String>,
) -> Detected {
    let mut d = Detected::default();
    for a in &cat.apps {
        if let Some(v) = a
            .winget
            .as_deref()
            .and_then(|w| winget_ids.get(&w.to_ascii_lowercase()))
        {
            d.installed.insert(
                a.id.clone(),
                Installed {
                    version: v.clone(),
                    via_winget: true,
                },
            );
        } else if let Some(v) = arp_match(a, arp) {
            d.installed.insert(
                a.id.clone(),
                Installed {
                    version: v,
                    via_winget: false,
                },
            );
        }
    }
    d
}

fn arp_match(a: &AppEntry, arp: &HashMap<String, String>) -> Option<String> {
    let want = a.detect_name.as_deref()?.trim().to_lowercase();
    if want.is_empty() {
        return None;
    }
    if let Some(v) = arp.get(&want) {
        return Some(v.clone());
    }
    // "Steam" also matches "Steam (64-bit)" style names, but only as a prefix
    // followed by a space or bracket, so "Git" doesn't match "GitHub Desktop".
    arp.iter()
        .filter(|(name, _)| {
            name.strip_prefix(&want)
                .is_some_and(|rest| rest.starts_with([' ', '(']))
        })
        .map(|(_, v)| v.clone())
        .next()
}

fn up_to_app_ids(cat: &Catalogue, up: &HashMap<String, String>) -> HashMap<String, String> {
    let lower: HashSet<&String> = up.keys().collect();
    cat.apps
        .iter()
        .filter_map(|a| {
            let w = a.winget.as_deref()?.to_ascii_lowercase();
            lower.contains(&w).then(|| (a.id.clone(), up[&w].clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_winget_then_registry() {
        let cat = Catalogue::parse(
            r#"
[[app]]
id = "git"
name = "Git"
winget = "Git.Git"
detect_name = "Git"
[[app]]
id = "steam"
name = "Steam"
winget = "Valve.Steam"
detect_name = "Steam"
[[app]]
id = "gh"
name = "GitHub Desktop"
winget = "GitHub.GitHubDesktop"
[[app]]
id = "vlc"
name = "VLC"
winget = "VideoLAN.VLC"
detect_name = "VLC media player"
"#,
            "t",
        )
        .unwrap();
        let winget: HashMap<String, String> =
            [("git.git".to_string(), "2.56.1".to_string())].into();
        let arp: HashMap<String, String> = [
            ("steam (64-bit)".to_string(), "2.10".to_string()),
            ("github desktop".to_string(), "3.5".to_string()),
            ("vlc media playerx".to_string(), "1".to_string()),
        ]
        .into();
        let d = match_up(&cat, &winget, &arp);
        assert_eq!(
            d.installed["git"],
            Installed {
                version: "2.56.1".into(),
                via_winget: true
            }
        );
        assert_eq!(
            d.installed["steam"],
            Installed {
                version: "2.10".into(),
                via_winget: false
            }
        );
        assert!(
            !d.installed.contains_key("gh"),
            "no detect_name, not in winget"
        );
        assert!(
            !d.installed.contains_key("vlc"),
            "prefix must end at a word"
        );

        let up = up_to_app_ids(
            &cat,
            &[("git.git".to_string(), "2.57.0".to_string())].into(),
        );
        assert_eq!(up.get("git").map(String::as_str), Some("2.57.0"));
    }

    /// Read-only: the real registry has some installed programs.
    #[test]
    fn reads_real_apps_and_features() {
        assert!(!arp_names().is_empty());
    }
}
