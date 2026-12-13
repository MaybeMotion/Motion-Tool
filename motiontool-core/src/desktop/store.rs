//! Named layouts (`desktop_layouts.toml`) and the icon colour cache
//! (`desktop_colours.json`), both in MotionTool's data folder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Colour, Snapshot};
use crate::{paths, Error, Result};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
    /// Local time, "2026-12-13 14:02".
    pub saved: String,
    pub snapshot: Snapshot,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Layouts {
    #[serde(default, rename = "layout")]
    pub list: Vec<Named>,
}

pub fn layouts_file() -> PathBuf {
    paths::data_dir().join("desktop_layouts.toml")
}

impl Layouts {
    pub fn load_from(path: &Path) -> Result<Layouts> {
        match std::fs::read_to_string(path) {
            Ok(t) => toml::from_str(&t).map_err(|e| Error::Parse { file: path.display().to_string(), msg: e.to_string() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Layouts::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn load() -> Result<Layouts> {
        Self::load_from(&layouts_file())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).map_err(|e| Error::Other(e.to_string()))?;
        paths::write_atomic(path, text.as_bytes())?;
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&layouts_file())
    }

    pub fn get(&self, name: &str) -> Option<&Named> {
        self.list.iter().find(|l| l.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Adds or replaces a layout with this name.
    pub fn put(&mut self, name: &str, snapshot: Snapshot) {
        let saved = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        let name = name.trim().to_string();
        match self.list.iter_mut().find(|l| l.name.eq_ignore_ascii_case(&name)) {
            Some(l) => {
                l.snapshot = snapshot;
                l.saved = saved;
            }
            None => self.list.push(Named { name, saved, snapshot }),
        }
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let n = self.list.len();
        self.list.retain(|l| !l.name.eq_ignore_ascii_case(name.trim()));
        self.list.len() != n
    }
}

/// Icon colours by "parsing name|modified", so an icon is only looked at again when it changes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ColourCache {
    pub colours: HashMap<String, Colour>,
}

pub fn colour_key(parsing: &str, modified: Option<i64>) -> String {
    format!("{}|{}", parsing.to_ascii_lowercase(), modified.unwrap_or(0))
}

impl ColourCache {
    pub fn file() -> PathBuf {
        paths::data_dir().join("desktop_colours.json")
    }

    pub fn load() -> ColourCache {
        std::fs::read(Self::file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Keeps only the keys still in use, then writes the file.
    pub fn save(&mut self, keep: &[String]) {
        self.colours.retain(|k, _| keep.contains(k));
        if let Ok(b) = serde_json::to_vec(self) {
            let _ = paths::write_atomic(&Self::file(), &b);
        }
    }
}
