//! The parts of Windows that tweaks change, behind one trait so the history
//! engine can be tested without touching the real PC.
//!
//! * [`WindowsSystem`] – the real registry and Service Control Manager.
//! * [`MemorySystem`]  – an in-memory stand-in used by the unit tests.

pub mod knob;
mod memory;
mod windows_impl;

pub use knob::Knob;
pub use memory::MemorySystem;
pub use windows_impl::{key_written, subkeys, value_names, WindowsSystem};

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Hive {
    #[serde(rename = "HKLM")]
    LocalMachine,
    #[serde(rename = "HKCU")]
    CurrentUser,
    #[serde(rename = "HKCR")]
    ClassesRoot,
    #[serde(rename = "HKU")]
    Users,
}

impl Hive {
    pub fn short(self) -> &'static str {
        match self {
            Hive::LocalMachine => "HKLM",
            Hive::CurrentUser => "HKCU",
            Hive::ClassesRoot => "HKCR",
            Hive::Users => "HKU",
        }
    }

    pub fn parse(s: &str) -> Option<Hive> {
        match s.trim().to_ascii_uppercase().as_str() {
            "HKLM" | "HKEY_LOCAL_MACHINE" => Some(Hive::LocalMachine),
            "HKCU" | "HKEY_CURRENT_USER" => Some(Hive::CurrentUser),
            "HKCR" | "HKEY_CLASSES_ROOT" => Some(Hive::ClassesRoot),
            "HKU" | "HKEY_USERS" => Some(Hive::Users),
            _ => None,
        }
    }

    /// Changing it needs admin rights (HKLM, HKCR machine part, other users).
    pub fn needs_admin(self) -> bool {
        !matches!(self, Hive::CurrentUser)
    }
}

/// A registry value with its type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegValue {
    Dword(u32),
    /// Stored as text in TOML (TOML integers are signed 64-bit).
    Qword(#[serde(with = "u64_text")] u64),
    Sz(String),
    ExpandSz(String),
    MultiSz(Vec<String>),
    /// Hex text in TOML.
    Binary(#[serde(with = "hex_bytes")] Vec<u8>),
}

impl fmt::Display for RegValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegValue::Dword(v) => write!(f, "{v} (DWORD)"),
            RegValue::Qword(v) => write!(f, "{v} (QWORD)"),
            RegValue::Sz(s) => write!(f, "\"{s}\""),
            RegValue::ExpandSz(s) => write!(f, "\"{s}\" (expandable)"),
            RegValue::MultiSz(v) => write!(
                f,
                "[{}]",
                v.iter()
                    .map(|s| format!("\"{s}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            RegValue::Binary(b) => {
                let shown: String = b
                    .iter()
                    .take(16)
                    .map(|x| format!("{x:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                write!(
                    f,
                    "{shown}{} (binary)",
                    if b.len() > 16 { " …" } else { "" }
                )
            }
        }
    }
}

/// How a service starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartType {
    Boot,
    System,
    Automatic,
    AutomaticDelayed,
    Manual,
    Disabled,
}

impl StartType {
    pub fn label(self) -> &'static str {
        match self {
            StartType::Boot => "Boot",
            StartType::System => "System",
            StartType::Automatic => "Automatic",
            StartType::AutomaticDelayed => "Automatic (delayed)",
            StartType::Manual => "Manual",
            StartType::Disabled => "Disabled",
        }
    }
}

/// Everything the history engine needs from the system.
pub trait System: Send + Sync {
    fn key_exists(&self, hive: Hive, key: &str) -> Result<bool>;
    fn get_value(&self, hive: Hive, key: &str, name: &str) -> Result<Option<RegValue>>;
    /// Creates missing keys on the way.
    fn set_value(&self, hive: Hive, key: &str, name: &str, value: &RegValue) -> Result<()>;
    /// Missing value or key is not an error.
    fn delete_value(&self, hive: Hive, key: &str, name: &str) -> Result<()>;
    /// Deletes the key only if it has no values and no subkeys. Returns true if deleted.
    fn delete_key_if_empty(&self, hive: Hive, key: &str) -> Result<bool>;

    /// None when the service doesn't exist on this PC.
    fn service_start(&self, name: &str) -> Result<Option<StartType>>;
    fn set_service_start(&self, name: &str, start: StartType) -> Result<()>;

    /// Whether a scheduled task (full path, e.g. `\Microsoft\Windows\Autochk\Proxy`)
    /// is enabled; None when it doesn't exist on this PC.
    fn task_enabled(&self, path: &str) -> Result<Option<bool>>;
    fn set_task_enabled(&self, path: &str, enabled: bool) -> Result<()>;

    /// A setting outside the registry (see [`Knob`]): None when it isn't on
    /// this PC; an error when it can't be read (often: needs admin).
    fn setting(&self, knob: &Knob) -> Result<Option<String>>;
    fn set_setting(&self, knob: &Knob, value: &str) -> Result<()>;

    /// Names of a key's subkeys (empty if it doesn't exist).
    fn subkeys(&self, hive: Hive, key: &str) -> Result<Vec<String>>;

    /// The desktop's icon layout (a [`crate::desktop::Snapshot`] as JSON); None
    /// when there is no desktop to read.
    fn desktop_layout(&self) -> Result<Option<String>> {
        Ok(None)
    }
    /// Puts icons where a layout has them (new icons go into free cells).
    fn set_desktop_layout(&self, _snapshot: &str) -> Result<()> {
        Err(crate::Error::Other("there's no desktop here".into()))
    }
}

/// `a\b\c` → [`a`, `a\b`, `a\b\c`].
pub fn key_ancestors(key: &str) -> Vec<String> {
    let parts: Vec<&str> = key.split('\\').filter(|p| !p.is_empty()).collect();
    (1..=parts.len()).map(|n| parts[..n].join("\\")).collect()
}

mod u64_text {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&v.iter().map(|b| format!("{b:02x}")).collect::<String>())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if !s.len().is_multiple_of(2) {
            return Err(serde::de::Error::custom("odd number of hex digits"));
        }
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(serde::de::Error::custom))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Action, Engine};
    use crate::testutil::TempDir;

    /// The real registry, under MotionTool's own HKCU key (removed again).
    #[test]
    fn real_registry_round_trip() {
        let sys = WindowsSystem;
        let base = format!(
            r"Software\Motion\MotionTool\UnitTest-{}",
            std::process::id()
        );
        let key = format!(r"{base}\Deeper\Still");
        let values = [
            RegValue::Dword(0xDEAD_BEEF),
            RegValue::Qword(u64::MAX - 1),
            RegValue::Sz("héllo ✓".into()),
            RegValue::ExpandSz(r"%TEMP%\x".into()),
            RegValue::MultiSz(vec!["a".into(), "".into(), "c".into()]),
            RegValue::Binary(vec![0, 1, 2, 255]),
        ];
        for (i, v) in values.iter().enumerate() {
            sys.set_value(Hive::CurrentUser, &key, &format!("v{i}"), v)
                .unwrap();
            let back = sys
                .get_value(Hive::CurrentUser, &key, &format!("v{i}"))
                .unwrap()
                .unwrap();
            // Empty strings inside a multi-string can't survive the registry format.
            let want = match v {
                RegValue::MultiSz(l) => {
                    RegValue::MultiSz(l.iter().filter(|s| !s.is_empty()).cloned().collect())
                }
                v => v.clone(),
            };
            assert_eq!(back, want);
        }
        for i in 0..values.len() {
            sys.delete_value(Hive::CurrentUser, &key, &format!("v{i}"))
                .unwrap();
        }
        assert!(sys.delete_key_if_empty(Hive::CurrentUser, &key).unwrap());
        assert!(sys
            .delete_key_if_empty(Hive::CurrentUser, &format!(r"{base}\Deeper"))
            .unwrap());
        assert!(sys.delete_key_if_empty(Hive::CurrentUser, &base).unwrap());

        // And through the history engine: apply, then undo leaves no trace.
        let dir = TempDir::new();
        let eng = Engine::new(&sys, dir.path().join("h.toml"));
        let a = Action::RegSet {
            hive: Hive::CurrentUser,
            key: key.clone(),
            name: "X".into(),
            value: RegValue::Dword(1),
        };
        let id = eng
            .apply("real", "test", &[a], false)
            .unwrap()
            .entry_id
            .unwrap();
        assert!(sys.key_exists(Hive::CurrentUser, &key).unwrap());
        let u = eng.undo(&[id], false).unwrap();
        assert!(u.failures.is_empty(), "{:?}", u.failures);
        assert!(!sys.key_exists(Hive::CurrentUser, &base).unwrap());
    }

    #[test]
    fn real_services_are_read() {
        let sys = WindowsSystem;
        assert!(sys.service_start("Winmgmt").unwrap().is_some());
        assert_eq!(sys.service_start("NoSuchServiceMotionTool").unwrap(), None);
    }
}
