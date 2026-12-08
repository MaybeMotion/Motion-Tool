//! The app catalogue: `apps.toml` (built into the exe) plus your own entries
//! in `custom-apps.toml` in the data folder.

use serde::{Deserialize, Serialize};

use crate::{paths, Error, Result};

const BUILTIN: &str = include_str!("../../apps.toml");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum InstallerKind {
    #[default]
    Exe,
    Msi,
}

/// An official direct download, for apps that aren't on winget.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fallback {
    pub url: String,
    /// Hosts the download (and every redirect) must stay on.
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The Authenticode signer's name must contain this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<String>,
    #[serde(default)]
    pub kind: InstallerKind,
    /// Empty: the installer shows its own window.
    #[serde(default)]
    pub silent_args: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    #[serde(default = "other")]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub open_source: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winget: Option<String>,
    /// "Apps & features" name, to detect apps not installed through winget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detect_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// No verified way to install it yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_url: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    /// Came from custom-apps.toml.
    #[serde(skip)]
    pub custom: bool,
}

fn other() -> String {
    "Other".into()
}

/// How an app gets installed.
#[derive(Clone, Debug, PartialEq)]
pub enum Method<'a> {
    Winget(&'a str),
    Direct(&'a Fallback),
    /// Marked "needs URL": can't be installed yet.
    Unavailable,
}

impl AppEntry {
    /// winget first, then the official download.
    pub fn method(&self) -> Method<'_> {
        if self.needs_url {
            return Method::Unavailable;
        }
        match (&self.winget, &self.fallback) {
            (Some(id), _) => Method::Winget(id),
            (None, Some(f)) => Method::Direct(f),
            _ => Method::Unavailable,
        }
    }

    /// Text to search in (lower case).
    pub fn haystack(&self) -> String {
        format!(
            "{} {} {} {} {}",
            self.name,
            self.category,
            self.description,
            self.winget.as_deref().unwrap_or(""),
            self.id
        )
        .to_lowercase()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    pub id: String,
    pub name: String,
    pub apps: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Catalogue {
    #[serde(default, rename = "bundle", skip_serializing_if = "Vec::is_empty")]
    pub bundles: Vec<Bundle>,
    #[serde(default, rename = "app")]
    pub apps: Vec<AppEntry>,
}

/// Categories in the order the Apps page shows them.
pub const CATEGORY_ORDER: [&str; 15] = [
    "Essentials",
    "Browsers",
    "Social",
    "AI",
    "Media",
    "Gaming",
    "Privacy",
    "Downloads",
    "Hardware",
    "Office",
    "Creative",
    "Dev",
    "Making",
    "Utilities",
    "Other",
];

impl Catalogue {
    pub fn parse(text: &str, file: &str) -> Result<Catalogue> {
        toml::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| Error::Parse {
            file: file.into(),
            msg: e.to_string(),
        })
    }

    /// The catalogue built into MotionTool.
    pub fn builtin() -> Catalogue {
        Catalogue::parse(BUILTIN, "apps.toml").expect("built-in apps.toml is valid")
    }

    /// Built-in plus custom entries. Problems with the custom file are returned, never fatal.
    pub fn load() -> (Catalogue, Vec<String>) {
        let mut cat = Catalogue::builtin();
        let mut problems = Vec::new();
        match load_custom() {
            Ok(custom) => {
                for mut app in custom {
                    app.custom = true;
                    if let Some(existing) = cat.apps.iter_mut().find(|a| a.id == app.id) {
                        *existing = app; // your entry wins
                    } else {
                        cat.apps.push(app);
                    }
                }
            }
            Err(e) => problems.push(e.to_string()),
        }
        problems.extend(cat.validate());
        (cat, problems)
    }

    pub fn get(&self, id: &str) -> Option<&AppEntry> {
        self.apps.iter().find(|a| a.id == id)
    }

    /// Categories present, in display order.
    pub fn categories(&self) -> Vec<String> {
        let mut cats: Vec<String> = Vec::new();
        for c in CATEGORY_ORDER {
            if self.apps.iter().any(|a| a.category == c) {
                cats.push(c.to_string());
            }
        }
        for a in &self.apps {
            if !cats.contains(&a.category) {
                cats.push(a.category.clone());
            }
        }
        cats
    }

    /// Problems that would make an entry unsafe or ambiguous.
    pub fn validate(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for a in &self.apps {
            if !seen.insert(a.id.as_str()) {
                out.push(format!("\"{}\" appears twice", a.id));
            }
            out.extend(validate_entry(a).err());
        }
        for b in &self.bundles {
            for id in &b.apps {
                if self.get(id).is_none() {
                    out.push(format!("bundle \"{}\" lists unknown app \"{id}\"", b.name));
                }
            }
        }
        out
    }
}

/// winget ids look like `Publisher.Package` (letters, digits, `.-_+`).
pub fn valid_winget_id(id: &str) -> bool {
    let ok_chars = id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || ".-_+".contains(c));
    ok_chars && id.contains('.') && !id.starts_with('.') && !id.ends_with('.') && id.len() <= 128
}

/// The host part of an https URL, or None.
pub fn https_host(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    u.host_str().map(|h| h.to_ascii_lowercase())
}

/// `host` is one of `domains` or a subdomain of one.
pub fn host_allowed(host: &str, domains: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    domains.iter().any(|d| {
        let d = d.trim().trim_start_matches('.').to_ascii_lowercase();
        !d.is_empty() && (host == d || host.ends_with(&format!(".{d}")))
    })
}

pub fn validate_entry(a: &AppEntry) -> std::result::Result<(), String> {
    let who = if a.name.is_empty() {
        a.id.clone()
    } else {
        a.name.clone()
    };
    if a.id.trim().is_empty()
        || !a
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "{who}: the id may only use letters, digits, - and _"
        ));
    }
    if a.name.trim().is_empty() {
        return Err(format!("{}: needs a name", a.id));
    }
    if let Some(w) = &a.winget {
        if !valid_winget_id(w) {
            return Err(format!(
                "{who}: \"{w}\" doesn't look like a winget id (Publisher.Package)"
            ));
        }
    }
    if let Some(f) = &a.fallback {
        let host = https_host(&f.url)
            .ok_or_else(|| format!("{who}: the download must be an https:// address"))?;
        if f.domains.is_empty() {
            return Err(format!(
                "{who}: list the vendor's domain(s) the download may come from"
            ));
        }
        if !host_allowed(&host, &f.domains) {
            return Err(format!(
                "{who}: {host} isn't one of the allowed domains ({})",
                f.domains.join(", ")
            ));
        }
        if let Some(h) = &f.sha256 {
            if h.len() != 64 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("{who}: sha256 must be 64 hex digits"));
            }
        }
    }
    if a.winget.is_none() && a.fallback.is_none() && !a.needs_url {
        return Err(format!("{who}: needs a winget id or a download URL"));
    }
    Ok(())
}

pub fn custom_file() -> std::path::PathBuf {
    paths::data_dir().join("custom-apps.toml")
}

pub fn load_custom() -> Result<Vec<AppEntry>> {
    match paths::read_text(&custom_file()) {
        Ok(text) => Ok(Catalogue::parse(&text, "custom-apps.toml")?.apps),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

pub fn save_custom(apps: &[AppEntry]) -> Result<()> {
    let cat = Catalogue {
        bundles: Vec::new(),
        apps: apps.to_vec(),
    };
    let body = toml::to_string(&cat).map_err(|e| Error::Other(e.to_string()))?;
    paths::write_atomic(
        &custom_file(),
        format!("# Your own apps for MotionTool (same format as apps.toml).\n\n{body}").as_bytes(),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalogue_is_valid_and_complete() {
        let c = Catalogue::builtin();
        assert_eq!(c.validate(), Vec::<String>::new());
        let essentials = c
            .bundles
            .iter()
            .find(|b| b.id == "louis-essentials")
            .expect("bundle");
        assert_eq!(essentials.apps.len(), 15);
        // Every app either installs a verified way or is honestly marked.
        for a in &c.apps {
            match a.method() {
                Method::Unavailable => {
                    assert!(a.needs_url && a.note.is_some(), "{} must explain why", a.id)
                }
                Method::Direct(f) => assert!(
                    f.signer.is_some() || f.sha256.is_some(),
                    "{}: direct downloads need a signer or hash",
                    a.id
                ),
                Method::Winget(_) => {}
            }
        }
        assert_eq!(
            c.get("jagex-launcher")
                .map(|a| matches!(a.method(), Method::Direct(_))),
            Some(true)
        );
        assert_eq!(
            c.get("riot-client").map(|a| a.method()),
            Some(Method::Unavailable)
        );
        assert!(c.categories().first().is_some_and(|x| x == "Essentials"));
    }

    #[test]
    fn unsafe_entries_are_refused() {
        let base = AppEntry {
            id: "x".into(),
            name: "X".into(),
            category: "Other".into(),
            description: String::new(),
            open_source: false,
            icon: None,
            homepage: None,
            winget: None,
            detect_name: None,
            note: None,
            needs_url: false,
            fallback: Some(Fallback {
                url: "https://dl.example.com/x.exe".into(),
                domains: vec!["example.com".into()],
                sha256: None,
                signer: None,
                kind: InstallerKind::Exe,
                silent_args: "/S".into(),
            }),
            custom: true,
        };
        assert!(validate_entry(&base).is_ok());
        let mut http = base.clone();
        http.fallback.as_mut().unwrap().url = "http://dl.example.com/x.exe".into();
        assert!(validate_entry(&http).is_err(), "plain http");
        let mut other = base.clone();
        other.fallback.as_mut().unwrap().url = "https://evil-example.com/x.exe".into();
        assert!(validate_entry(&other).is_err(), "lookalike domain");
        let mut wid = base.clone();
        wid.winget = Some("not an id".into());
        assert!(validate_entry(&wid).is_err());
        let mut none = base;
        none.fallback = None;
        assert!(validate_entry(&none).is_err());
    }

    #[test]
    fn hosts_and_ids() {
        assert!(host_allowed("cdn.jagex.com", &["cdn.jagex.com".into()]));
        assert!(host_allowed("a.b.example.com", &["example.com".into()]));
        assert!(!host_allowed(
            "example.com.evil.net",
            &["example.com".into()]
        ));
        assert!(!host_allowed("notexample.com", &["example.com".into()]));
        assert!(valid_winget_id("Notepad++.Notepad++"));
        assert!(valid_winget_id("Python.Python.3.15"));
        assert!(!valid_winget_id("Steam"));
        assert_eq!(
            https_host("https://CDN.Jagex.com/x"),
            Some("cdn.jagex.com".into())
        );
        assert_eq!(https_host("ftp://x.com/y"), None);
    }
}
