//! MotionTool's settings (`settings.toml` in the data folder), shared by the
//! app and the CLI.

use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Animations {
    /// Follow Windows' "Animation effects" setting.
    #[default]
    Auto,
    Full,
    Reduced,
}

impl Animations {
    pub fn suite_str(self) -> &'static str {
        match self {
            Animations::Auto => "auto",
            Animations::Full => "full",
            Animations::Reduced => "reduced",
        }
    }
    pub fn parse_suite(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Animations::Auto),
            "full" => Some(Animations::Full),
            "reduced" => Some(Animations::Reduced),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A motion-theme id ("midnight", "daylight"…).
    pub theme: String,
    /// "#RRGGBB" to override the theme's accent.
    pub accent: Option<String>,
    /// Mica backdrop (Windows 11, dark themes).
    pub glass: bool,
    pub animations: Animations,
    /// Use the theme picked for the whole Motion suite (suite.toml).
    pub follow_suite: bool,

    /// Preview everything, change nothing.
    pub dry_run: bool,
    /// Offer "Delete permanently" next to "Move to Recycle Bin".
    pub allow_permanent_delete: bool,
    /// Make a restore point before tweaks, batch uninstalls and profile runs.
    pub auto_restore_point: bool,
    /// Ask for admin rights when MotionTool starts.
    pub elevate_at_launch: bool,
    /// The Desktop page: sort mode, layout options, pins, Recycle Bin rule.
    pub desktop: crate::desktop::Options,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: motion_theme_default().into(),
            accent: None,
            glass: true,
            animations: Animations::Auto,
            follow_suite: true,
            dry_run: false,
            allow_permanent_delete: false,
            auto_restore_point: true,
            elevate_at_launch: true,
            desktop: crate::desktop::Options::default(),
        }
    }
}

fn motion_theme_default() -> &'static str {
    "midnight"
}

impl Settings {
    pub fn load() -> Settings {
        paths::read_text(&paths::settings_file())
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let body = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        paths::write_atomic(
            &paths::settings_file(),
            format!("# MotionTool settings\n\n{body}").as_bytes(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_defaults_and_partial_files() {
        let d = Settings::default();
        assert!(!d.allow_permanent_delete, "Recycle Bin by default");
        assert!(d.auto_restore_point);
        let s: Settings = toml::from_str("dry_run = true\nsomething_new = 1").unwrap();
        assert!(s.dry_run && s.auto_restore_point);
        let round: Settings = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        assert_eq!(round, s);
    }
}
