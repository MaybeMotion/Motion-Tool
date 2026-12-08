//! Power plans: list them, add Ultimate Performance and a "MotionTool Gaming"
//! plan, switch between plans (recorded in History, so it can be undone) and
//! remove the plans MotionTool added.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::history::Action;
use crate::system::knob::{all_guids, find_guid};
use crate::system::Knob;
use crate::{cmd, Error, Result};

pub const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
pub const HIGH_PERFORMANCE: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
pub const POWER_SAVER: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";
/// Windows' hidden Ultimate Performance template.
pub const ULTIMATE_TEMPLATE: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";
/// The plans MotionTool adds have fixed GUIDs, so they're found again later.
pub const MT_ULTIMATE: &str = "4d6f7469-6f6e-546f-6f6c-556c74696d61";
pub const MT_GAMING: &str = "4d6f7469-6f6e-546f-6f6c-47616d696e67";

/// (subgroup, setting, value when plugged in, what it is) for the Gaming plan.
pub const GAMING_SETTINGS: &[(&str, &str, u32, &str)] = &[
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "893dee8e-2bef-41e0-89c6-b55d0929964c",
        100,
        "Minimum processor state 100%",
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "0cc5b647-c1df-4637-891a-dec35c318583",
        100,
        "Keep all CPU cores unparked",
    ),
    (
        "2a737441-1930-4402-8d77-b2bebba308a3",
        "48e6b7a6-50f5-4782-a5d4-53bb8f07e226",
        0,
        "USB selective suspend off",
    ),
    (
        "501a4d13-42af-4429-9fd1-a8139a2c2c12",
        "ee12f906-d277-404b-b6da-e5fa1a576df5",
        0,
        "PCI Express power saving off",
    ),
    (
        "0012ee47-9041-4b5d-9b77-535fba8b1442",
        "6738e2c4-e8a5-4a42-b16a-e040e769756e",
        0,
        "Hard disks never turn off",
    ),
    (
        "238c9fa8-0aad-41ed-83f4-97be242c8f20",
        "29f6c1db-86da-48c5-9fdb-f2b67b1f44da",
        0,
        "Never sleep when plugged in",
    ),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

impl Scheme {
    pub fn added_by_motiontool(&self) -> bool {
        self.guid == MT_ULTIMATE || self.guid == MT_GAMING
    }

    /// One line on what the plan is for.
    pub fn blurb(&self) -> &'static str {
        match self.guid.as_str() {
            BALANCED => "Windows' default. Speeds up when needed and saves power when idle. Best for most PCs, and laptops on battery.",
            HIGH_PERFORMANCE => "Keeps the CPU at higher clocks. Uses more power for a small gain in responsiveness.",
            POWER_SAVER => "Slows the PC down to save power.",
            ULTIMATE_TEMPLATE | MT_ULTIMATE => "Windows' workstation plan: no power saving anywhere, so the lowest latency. More heat and power; not for laptops on battery.",
            MT_GAMING => "MotionTool's plan: High performance with all cores unparked, USB and PCIe power saving off, and no sleep when plugged in.",
            _ => "",
        }
    }
}

fn names() -> &'static Mutex<HashMap<String, String>> {
    static N: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    N.get_or_init(Default::default)
}

/// A plan's name (from the last list, or the well-known ones).
pub fn scheme_label(guid: &str) -> String {
    let g = guid.to_ascii_lowercase();
    if let Some(n) = names().lock().unwrap().get(&g) {
        return n.clone();
    }
    match g.as_str() {
        BALANCED => "Balanced".into(),
        HIGH_PERFORMANCE => "High performance".into(),
        POWER_SAVER => "Power saver".into(),
        MT_ULTIMATE | ULTIMATE_TEMPLATE => "Ultimate Performance".into(),
        MT_GAMING => "MotionTool Gaming".into(),
        _ => format!("Plan {}", &g[..g.len().min(8)]),
    }
}

/// `powercfg /list` lines: "Power Scheme GUID: <guid>  (Name) *".
pub fn parse_list(out: &str) -> Vec<Scheme> {
    out.lines()
        .filter_map(|l| {
            let guid = find_guid(l)?;
            let name = l
                .split_once('(')
                .and_then(|(_, r)| r.rsplit_once(')'))
                .map(|(n, _)| n.trim().to_string())
                .unwrap_or_else(|| scheme_label(&guid));
            Some(Scheme {
                guid,
                name,
                active: l.trim_end().ends_with('*'),
            })
        })
        .collect()
}

pub fn list() -> Result<Vec<Scheme>> {
    let o = cmd::run("powercfg.exe", &["/list"])?;
    if o.code != 0 {
        return Err(Error::Other(format!(
            "powercfg /list failed: {}",
            o.stdout.trim()
        )));
    }
    let schemes = parse_list(&o.stdout);
    let mut n = names().lock().unwrap();
    for s in &schemes {
        n.insert(s.guid.clone(), s.name.clone());
    }
    Ok(schemes)
}

fn powercfg(args: &[&str]) -> Result<String> {
    let o = cmd::run("powercfg.exe", args)?;
    if o.code != 0 {
        let msg = if o.stdout.trim().is_empty() {
            o.stderr
        } else {
            o.stdout
        };
        return Err(Error::Other(format!(
            "powercfg {}: {}",
            args.first().unwrap_or(&""),
            msg.trim()
        )));
    }
    Ok(o.stdout)
}

/// Adds Ultimate Performance (unless the PC already has it). Returns its GUID.
pub fn add_ultimate(dry_run: bool) -> Result<String> {
    if let Some(s) = list()?
        .into_iter()
        .find(|s| s.guid == MT_ULTIMATE || s.guid == ULTIMATE_TEMPLATE)
    {
        return Ok(s.guid);
    }
    if !dry_run {
        let out = powercfg(&["-duplicatescheme", ULTIMATE_TEMPLATE, MT_ULTIMATE])?;
        if !all_guids(&out).iter().any(|g| g == MT_ULTIMATE) {
            return Err(Error::Other(
                "Windows didn't add Ultimate Performance".into(),
            ));
        }
    }
    Ok(MT_ULTIMATE.into())
}

/// Adds the MotionTool Gaming plan (or refreshes its settings). Returns its GUID.
pub fn add_gaming(dry_run: bool) -> Result<String> {
    let have = list()?;
    if dry_run {
        return Ok(MT_GAMING.into());
    }
    if !have.iter().any(|s| s.guid == MT_GAMING) {
        // High performance is hidden on Modern Standby laptops: start from Balanced there.
        let base = if have.iter().any(|s| s.guid == HIGH_PERFORMANCE) {
            HIGH_PERFORMANCE
        } else {
            BALANCED
        };
        powercfg(&["-duplicatescheme", base, MT_GAMING])?;
        powercfg(&["-changename", MT_GAMING, "MotionTool Gaming", "High performance with no power saving on USB, PCIe, CPU cores or sleep when plugged in. Added by MotionTool."])?;
    }
    for (sub, setting, v, _) in GAMING_SETTINGS {
        // A setting missing on this PC (no PCIe ASPM on some desktops) isn't fatal.
        if let Err(e) = powercfg(&["/setacvalueindex", MT_GAMING, sub, setting, &v.to_string()]) {
            tracing::warn!("gaming plan: {e}");
        }
    }
    let _ = list(); // refresh names
    Ok(MT_GAMING.into())
}

/// Removes a plan MotionTool added (never Windows' own, never the active one).
pub fn remove(guid: &str, dry_run: bool) -> Result<()> {
    let s = list()?
        .into_iter()
        .find(|s| s.guid == guid)
        .ok_or_else(|| Error::Other("That plan isn't on this PC".into()))?;
    if !s.added_by_motiontool() {
        return Err(Error::Other(
            "MotionTool only removes the plans it added".into(),
        ));
    }
    if s.active {
        return Err(Error::Other("Switch to another plan first".into()));
    }
    if !dry_run {
        powercfg(&["-delete", guid])?;
    }
    Ok(())
}

/// The History step that switches plan (undo switches back).
pub fn activate_action(guid: &str) -> Action {
    Action::Setting {
        knob: Knob::PowerScheme,
        value: guid.to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_is_parsed() {
        let out = "\nExisting Power Schemes (* Active)\n-----------------------------------\nPower Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced) *\nPower Scheme GUID: 4d6f7469-6f6e-546f-6f6c-47616d696e67  (MotionTool Gaming)\n";
        let s = parse_list(out);
        assert_eq!(s.len(), 2);
        assert!(s[0].active && s[0].name == "Balanced");
        assert!(s[1].added_by_motiontool() && !s[1].active);
    }

    /// Read-only.
    #[test]
    fn real_plans_are_listed() {
        let s = list().unwrap();
        assert_eq!(s.iter().filter(|s| s.active).count(), 1);
    }
}
