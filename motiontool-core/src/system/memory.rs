//! An in-memory registry and service list, for tests and dry runs.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use super::{Hive, Knob, RegValue, StartType, System};
use crate::{Error, Result};

/// One key and its values, for comparing whole states in tests.
pub type Snapshot = (Hive, String, Vec<(String, RegValue)>);

#[derive(Default)]
pub struct MemorySystem {
    /// (hive, lowercase key) → values (lowercase name → (original name, value)).
    keys: Mutex<BTreeMap<(Hive, String), BTreeMap<String, RegValue>>>,
    services: Mutex<HashMap<String, StartType>>,
    tasks: Mutex<HashMap<String, bool>>,
    settings: Mutex<HashMap<String, String>>,
    /// Keys whose writes fail, to test rollback.
    pub fail_on_key: Mutex<Option<String>>,
    /// A pretend desktop for History's desktop layouts.
    desktop: Mutex<Option<std::sync::Arc<crate::desktop::memory::MemShell>>>,
}

fn k(key: &str) -> String {
    key.trim_matches('\\').to_ascii_lowercase()
}

impl MemorySystem {
    pub fn new() -> Self {
        Self::default()
    }

    /// Gives this pretend PC a desktop (layouts apply with the Recycle Bin rule on).
    pub fn set_desktop(&self, shell: std::sync::Arc<crate::desktop::memory::MemShell>) {
        *self.desktop.lock().unwrap() = Some(shell);
    }

    pub fn add_service(&self, name: &str, start: StartType) {
        self.services
            .lock()
            .unwrap()
            .insert(name.to_ascii_lowercase(), start);
    }

    /// Everything stored, for comparing whole states in tests.
    pub fn snapshot(&self) -> Vec<Snapshot> {
        self.keys
            .lock()
            .unwrap()
            .iter()
            .map(|((h, key), vals)| {
                (
                    *h,
                    key.clone(),
                    vals.iter().map(|(n, v)| (n.clone(), v.clone())).collect(),
                )
            })
            .collect()
    }

    pub fn add_task(&self, path: &str, enabled: bool) {
        self.tasks
            .lock()
            .unwrap()
            .insert(path.to_ascii_lowercase(), enabled);
    }

    /// Puts a knob on this pretend PC with a value.
    pub fn add_setting(&self, knob: &Knob, value: &str) {
        self.settings
            .lock()
            .unwrap()
            .insert(knob.target(), value.to_string());
    }

    pub fn settings_snapshot(&self) -> Vec<(String, String)> {
        let mut v: Vec<_> = self
            .settings
            .lock()
            .unwrap()
            .iter()
            .map(|(a, b)| (a.clone(), b.clone()))
            .collect();
        v.sort();
        v
    }

    pub fn tasks_snapshot(&self) -> Vec<(String, bool)> {
        let mut v: Vec<_> = self
            .tasks
            .lock()
            .unwrap()
            .iter()
            .map(|(a, b)| (a.clone(), *b))
            .collect();
        v.sort();
        v
    }

    pub fn services_snapshot(&self) -> Vec<(String, StartType)> {
        let mut v: Vec<_> = self
            .services
            .lock()
            .unwrap()
            .iter()
            .map(|(a, b)| (a.clone(), *b))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
}

impl System for MemorySystem {
    fn key_exists(&self, hive: Hive, key: &str) -> Result<bool> {
        Ok(self.keys.lock().unwrap().contains_key(&(hive, k(key))))
    }

    fn get_value(&self, hive: Hive, key: &str, name: &str) -> Result<Option<RegValue>> {
        Ok(self
            .keys
            .lock()
            .unwrap()
            .get(&(hive, k(key)))
            .and_then(|v| v.get(&name.to_ascii_lowercase()).cloned()))
    }

    fn set_value(&self, hive: Hive, key: &str, name: &str, value: &RegValue) -> Result<()> {
        if let Some(bad) = self.fail_on_key.lock().unwrap().as_deref() {
            if k(key) == k(bad) {
                return Err(Error::Win("simulated failure".into()));
            }
        }
        let mut keys = self.keys.lock().unwrap();
        for anc in super::key_ancestors(&k(key)) {
            keys.entry((hive, anc)).or_default();
        }
        keys.entry((hive, k(key)))
            .or_default()
            .insert(name.to_ascii_lowercase(), value.clone());
        Ok(())
    }

    fn delete_value(&self, hive: Hive, key: &str, name: &str) -> Result<()> {
        if let Some(v) = self.keys.lock().unwrap().get_mut(&(hive, k(key))) {
            v.remove(&name.to_ascii_lowercase());
        }
        Ok(())
    }

    fn delete_key_if_empty(&self, hive: Hive, key: &str) -> Result<bool> {
        let mut keys = self.keys.lock().unwrap();
        let me = k(key);
        let prefix = format!("{me}\\");
        let has_children = keys
            .keys()
            .any(|(h, kk)| *h == hive && kk.starts_with(&prefix));
        match keys.get(&(hive, me.clone())) {
            Some(v) if v.is_empty() && !has_children => {
                keys.remove(&(hive, me));
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn service_start(&self, name: &str) -> Result<Option<StartType>> {
        Ok(self
            .services
            .lock()
            .unwrap()
            .get(&name.to_ascii_lowercase())
            .copied())
    }

    fn set_service_start(&self, name: &str, start: StartType) -> Result<()> {
        let mut s = self.services.lock().unwrap();
        match s.get_mut(&name.to_ascii_lowercase()) {
            Some(v) => {
                *v = start;
                Ok(())
            }
            None => Err(Error::Other(format!("service {name} doesn't exist"))),
        }
    }

    fn task_enabled(&self, path: &str) -> Result<Option<bool>> {
        Ok(self
            .tasks
            .lock()
            .unwrap()
            .get(&path.to_ascii_lowercase())
            .copied())
    }

    fn set_task_enabled(&self, path: &str, enabled: bool) -> Result<()> {
        match self
            .tasks
            .lock()
            .unwrap()
            .get_mut(&path.to_ascii_lowercase())
        {
            Some(v) => {
                *v = enabled;
                Ok(())
            }
            None => Err(Error::Other(format!("task {path} doesn't exist"))),
        }
    }

    fn setting(&self, knob: &Knob) -> Result<Option<String>> {
        Ok(self.settings.lock().unwrap().get(&knob.target()).cloned())
    }

    fn set_setting(&self, knob: &Knob, value: &str) -> Result<()> {
        match self.settings.lock().unwrap().get_mut(&knob.target()) {
            Some(v) => {
                // Power values: a bare number sets both, keeping the plan.
                *v = match (knob, super::knob::parse_power(v)) {
                    (Knob::Power { .. }, Some((_, _, g)))
                        if super::knob::parse_power(value).is_none() =>
                    {
                        format!("{value}/{value}@{g}")
                    }
                    _ => value.to_string(),
                };
                Ok(())
            }
            None => Err(Error::Other(format!("{knob} isn't on this PC"))),
        }
    }

    fn subkeys(&self, hive: Hive, key: &str) -> Result<Vec<String>> {
        let me = k(key);
        let prefix = format!("{me}\\");
        let keys = self.keys.lock().unwrap();
        let mut out: Vec<String> = keys
            .keys()
            .filter(|(h, kk)| {
                *h == hive && kk.starts_with(&prefix) && !kk[prefix.len()..].contains('\\')
            })
            .map(|(_, kk)| kk[prefix.len()..].to_string())
            .collect();
        out.dedup();
        Ok(out)
    }

    fn desktop_layout(&self) -> Result<Option<String>> {
        use crate::desktop::Shell;
        match self.desktop.lock().unwrap().as_ref() {
            Some(s) => Ok(Some(crate::desktop::Snapshot::of(&s.read()?).to_json())),
            None => Ok(None),
        }
    }

    fn set_desktop_layout(&self, snapshot: &str) -> Result<()> {
        let shell = self.desktop.lock().unwrap().clone().ok_or_else(|| Error::Other("no desktop".into()))?;
        let snap = crate::desktop::Snapshot::parse(snapshot)?;
        crate::desktop::apply_snapshot(shell.as_ref(), &snap, true).map(|_| ())
    }
}
