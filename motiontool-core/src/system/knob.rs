//! Settings that live outside the registry, services and scheduled tasks, and
//! are read and changed through Windows' own tools: power settings
//! (`powercfg`), hibernation, boot options (`bcdedit`), optional features
//! (DISM), the active power plan and an adapter's DNS servers.
//!
//! Every knob's value is plain text, so it fits the history file:
//! * `Hibernate`    – "on" / "off"
//! * `Power`        – what's wanted is one number for both plugged in and on
//!   battery ("100"); what's read (and restored) is "AC/DC@plan-guid"
//! * `Bcd`          – the option's value ("yes", "legacy"…); "" = not set
//! * `Feature`      – "on" / "off"
//! * `PowerScheme`  – the active plan's GUID
//! * `Dns`          – "1.1.1.1,1.0.0.1"; "" = automatic (DHCP)

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{cmd, Error, Result};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "knob", rename_all = "snake_case")]
pub enum Knob {
    Hibernate,
    /// A power setting on the active plan, by subgroup and setting GUID.
    Power {
        subgroup: String,
        setting: String,
    },
    /// A boot option on the current boot entry.
    Bcd {
        name: String,
    },
    /// A Windows optional feature, by its DISM name.
    Feature {
        name: String,
    },
    PowerScheme,
    /// IPv4 DNS servers of one network adapter.
    Dns {
        interface: String,
        alias: String,
    },
    /// Whether desktop icons are shown at all: "shown" / "hidden".
    DesktopIcons,
    /// The Recycle Bin in Windows' desktop icon settings: "shown" / "hidden".
    RecycleBinIcon,
}

/// Well-known names for the power settings MotionTool uses.
pub fn power_setting_name(setting: &str) -> &str {
    match setting.to_ascii_lowercase().as_str() {
        "48e6b7a6-50f5-4782-a5d4-53bb8f07e226" => "USB selective suspend",
        "0cc5b647-c1df-4637-891a-dec35c318583" => "Minimum unparked CPU cores (%)",
        "893dee8e-2bef-41e0-89c6-b55d0929964c" => "Minimum processor state (%)",
        "ee12f906-d277-404b-b6da-e5fa1a576df5" => "PCI Express link state power management",
        "6738e2c4-e8a5-4a42-b16a-e040e769756e" => "Turn off hard disk after (s)",
        "29f6c1db-86da-48c5-9fdb-f2b67b1f44da" => "Sleep after (s)",
        _ => "Power setting",
    }
}

impl Knob {
    pub fn target(&self) -> String {
        match self {
            Knob::Hibernate => "knob:hibernate".into(),
            Knob::Power { subgroup, setting } => {
                format!("knob:power:{subgroup}:{setting}").to_ascii_lowercase()
            }
            Knob::Bcd { name } => format!("knob:bcd:{name}").to_ascii_lowercase(),
            Knob::Feature { name } => format!("knob:feature:{name}").to_ascii_lowercase(),
            Knob::PowerScheme => "knob:powerscheme".into(),
            Knob::Dns { interface, .. } => format!("knob:dns:{interface}").to_ascii_lowercase(),
            Knob::DesktopIcons => "knob:desktop-icons".into(),
            Knob::RecycleBinIcon => "knob:recycle-bin-icon".into(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Knob::Hibernate => "Hibernation".into(),
            Knob::Power { setting, .. } => format!("Power plan: {}", power_setting_name(setting)),
            Knob::Bcd { name } => format!("Boot option {name}"),
            Knob::Feature { name } => format!("Windows feature {name}"),
            Knob::PowerScheme => "Active power plan".into(),
            Knob::Dns { alias, .. } => format!("DNS servers of \"{alias}\""),
            Knob::DesktopIcons => "Desktop icons".into(),
            Knob::RecycleBinIcon => "Recycle Bin on the desktop".into(),
        }
    }

    pub fn needs_admin(&self) -> bool {
        !matches!(self, Knob::PowerScheme | Knob::DesktopIcons | Knob::RecycleBinIcon)
    }

    /// Whether what's there now is what `wanted` asks for.
    pub fn matches(&self, current: &str, wanted: &str) -> bool {
        match self {
            Knob::Power { .. } => match parse_power(current) {
                Some((ac, dc, _)) => {
                    wanted.parse::<u32>().is_ok_and(|w| ac == w && dc == w)
                        || current.eq_ignore_ascii_case(wanted)
                }
                None => false,
            },
            Knob::Dns { .. } => norm_dns(current) == norm_dns(wanted),
            _ => current.trim().eq_ignore_ascii_case(wanted.trim()),
        }
    }

    /// Readable value.
    pub fn show(&self, v: &str) -> String {
        match self {
            Knob::Hibernate | Knob::Feature { .. } => if v == "on" { "On" } else { "Off" }.into(),
            Knob::DesktopIcons | Knob::RecycleBinIcon => if v == "hidden" { "Hidden" } else { "Shown" }.into(),
            Knob::Power { .. } => match parse_power(v) {
                Some((ac, dc, _)) if ac == dc => format!("{ac}"),
                Some((ac, dc, _)) => format!("{ac} plugged in, {dc} on battery"),
                None => v.to_string(),
            },
            Knob::Bcd { .. } if v.is_empty() => "(not set)".into(),
            Knob::PowerScheme => crate::power::scheme_label(v),
            Knob::Dns { .. } if v.is_empty() => "Automatic (DHCP)".into(),
            Knob::Dns { .. } => crate::dns::describe(v),
            _ => v.to_string(),
        }
    }
}

impl fmt::Display for Knob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// "AC/DC@guid" → (ac, dc, guid).
pub fn parse_power(v: &str) -> Option<(u32, u32, String)> {
    let (vals, guid) = v.split_once('@')?;
    let (ac, dc) = vals.split_once('/')?;
    Some((
        ac.trim().parse().ok()?,
        dc.trim().parse().ok()?,
        guid.trim().to_string(),
    ))
}

fn norm_dns(v: &str) -> Vec<String> {
    v.split([',', ' ', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// The first GUID in some text, lower case.
pub fn find_guid(s: &str) -> Option<String> {
    let b = s.as_bytes();
    (0..b.len().saturating_sub(35)).find_map(|i| {
        let c = &s.get(i..i + 36)?;
        let ok = c.char_indices().all(|(j, ch)| {
            if [8, 13, 18, 23].contains(&j) {
                ch == '-'
            } else {
                ch.is_ascii_hexdigit()
            }
        });
        ok.then(|| c.to_ascii_lowercase())
    })
}

/// Every GUID in some text, in order.
pub fn all_guids(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(g) = find_guid(rest) {
        let at = rest.to_ascii_lowercase().find(&g).unwrap_or(0);
        out.push(g);
        rest = &rest[at + 36..];
    }
    out
}

/// The real thing, through Windows' tools.
pub(crate) mod real {
    use super::*;

    fn tool(program: &str, args: &[&str]) -> Result<String> {
        let o = cmd::run(program, args)?;
        if o.code != 0 {
            let msg = if o.stdout.trim().is_empty() {
                o.stderr
            } else {
                o.stdout
            };
            let line = msg
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("failed")
                .to_string();
            return Err(Error::Other(format!("{program}: {line}")));
        }
        Ok(o.stdout)
    }

    pub fn active_scheme() -> Result<String> {
        find_guid(&tool("powercfg.exe", &["/getactivescheme"])?)
            .ok_or_else(|| Error::Other("powercfg didn't name the active plan".into()))
    }

    /// The two "current index" values are the last two hex numbers powercfg prints.
    pub(crate) fn power_values(out: &str) -> Option<(u32, u32)> {
        let nums: Vec<u32> = out
            .lines()
            .filter_map(|l| l.rsplit_once(": 0x").or_else(|| l.rsplit_once(":  0x")))
            .filter_map(|(_, h)| u32::from_str_radix(h.trim(), 16).ok())
            .collect();
        (nums.len() >= 2).then(|| (nums[nums.len() - 2], nums[nums.len() - 1]))
    }

    pub fn get(k: &Knob) -> Result<Option<String>> {
        Ok(match k {
            Knob::Hibernate => {
                let sys = super::super::WindowsSystem;
                use super::super::System;
                let v = sys.get_value(
                    super::super::Hive::LocalMachine,
                    r"SYSTEM\CurrentControlSet\Control\Power",
                    "HibernateEnabled",
                )?;
                Some(
                    if matches!(v, Some(super::super::RegValue::Dword(0))) {
                        "off"
                    } else {
                        "on"
                    }
                    .into(),
                )
            }
            Knob::Power { subgroup, setting } => {
                let scheme = active_scheme()?;
                let o = cmd::run("powercfg.exe", &["/q", &scheme, subgroup, setting])?;
                if o.code != 0 {
                    return Ok(None); // not on this PC (desktop without a battery setting, etc.)
                }
                power_values(&o.stdout).map(|(ac, dc)| format!("{ac}/{dc}@{scheme}"))
            }
            Knob::Bcd { name } => {
                let out = tool("bcdedit.exe", &["/enum", "{current}"])?;
                let v = out.lines().find_map(|l| {
                    let mut it = l.splitn(2, char::is_whitespace);
                    let key = it.next()?;
                    key.eq_ignore_ascii_case(name)
                        .then(|| it.next().unwrap_or("").trim().to_string())
                });
                Some(v.unwrap_or_default())
            }
            Knob::Feature { name } => {
                let o = cmd::run(
                    "dism.exe",
                    &[
                        "/online",
                        "/English",
                        "/get-featureinfo",
                        &format!("/featurename:{name}"),
                    ],
                )?;
                if o.code == 740 || o.stdout.contains("Elevated permissions") {
                    return Err(Error::NeedsAdmin);
                }
                if o.code != 0 {
                    return Ok(None); // no such feature on this edition
                }
                let state = o
                    .stdout
                    .lines()
                    .find_map(|l| {
                        l.trim()
                            .strip_prefix("State :")
                            .map(|s| s.trim().to_ascii_lowercase())
                    })
                    .unwrap_or_default();
                Some(
                    if state.starts_with("enable") {
                        "on"
                    } else {
                        "off"
                    }
                    .into(),
                )
            }
            Knob::PowerScheme => Some(active_scheme()?),
            Knob::Dns { interface, .. } => crate::dns::read_static(interface)?,
            Knob::DesktopIcons => Some(crate::desktop::win::icons_shown()?),
            Knob::RecycleBinIcon => Some(crate::desktop::win::recycle_bin_shown()?),
        })
    }

    pub fn set(k: &Knob, v: &str) -> Result<()> {
        match k {
            Knob::Hibernate => {
                tool(
                    "powercfg.exe",
                    &["/hibernate", if v == "on" { "on" } else { "off" }],
                )?;
            }
            Knob::Power { subgroup, setting } => {
                let (ac, dc, scheme) = match parse_power(v) {
                    Some(x) => x,
                    None => {
                        let n: u32 = v
                            .parse()
                            .map_err(|_| Error::Other(format!("bad power value {v}")))?;
                        (n, n, active_scheme()?)
                    }
                };
                tool(
                    "powercfg.exe",
                    &[
                        "/setacvalueindex",
                        &scheme,
                        subgroup,
                        setting,
                        &ac.to_string(),
                    ],
                )?;
                tool(
                    "powercfg.exe",
                    &[
                        "/setdcvalueindex",
                        &scheme,
                        subgroup,
                        setting,
                        &dc.to_string(),
                    ],
                )?;
                if scheme == active_scheme()? {
                    tool("powercfg.exe", &["/setactive", &scheme])?; // re-apply so it takes effect now
                }
            }
            Knob::Bcd { name } => {
                if v.is_empty() {
                    let o = cmd::run("bcdedit.exe", &["/deletevalue", "{current}", name])?;
                    // "not found" is fine: it's already not set.
                    if o.code != 0
                        && !o.stdout.to_ascii_lowercase().contains("not found")
                        && !o.stderr.to_ascii_lowercase().contains("not found")
                    {
                        return Err(Error::Other(format!("bcdedit: {}", o.stdout.trim())));
                    }
                } else {
                    tool("bcdedit.exe", &["/set", "{current}", name, v])?;
                }
            }
            Knob::Feature { name } => {
                let feature = format!("/featurename:{name}");
                let args: Vec<&str> = if v == "on" {
                    vec![
                        "/online",
                        "/English",
                        "/enable-feature",
                        &feature,
                        "/all",
                        "/norestart",
                        "/quiet",
                    ]
                } else {
                    vec![
                        "/online",
                        "/English",
                        "/disable-feature",
                        &feature,
                        "/norestart",
                        "/quiet",
                    ]
                };
                let o = cmd::run("dism.exe", &args)?;
                // 3010: done, restart needed.
                if o.code != 0 && o.code != 3010 {
                    return Err(Error::Other(format!(
                        "DISM couldn't change {name} (code {})",
                        o.code
                    )));
                }
            }
            Knob::PowerScheme => {
                tool("powercfg.exe", &["/setactive", v])?;
            }
            Knob::Dns { alias, .. } => crate::dns::set_servers(alias, v)?,
            Knob::DesktopIcons => crate::desktop::win::set_icons_shown(v != "hidden")?,
            Knob::RecycleBinIcon => crate::desktop::win::set_recycle_bin_shown(v != "hidden")?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guids_and_power_values() {
        let s = "Power Scheme GUID: 381B4222-F694-41F0-9685-FF5BB260DF2E  (Balanced)";
        assert_eq!(
            find_guid(s).unwrap(),
            "381b4222-f694-41f0-9685-ff5bb260df2e"
        );
        assert_eq!(
            all_guids(
                "a 381b4222-f694-41f0-9685-ff5bb260df2e b 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"
            )
            .len(),
            2
        );
        assert_eq!(parse_power("1/0@abc"), Some((1, 0, "abc".into())));
        let k = Knob::Power {
            subgroup: "s".into(),
            setting: "x".into(),
        };
        assert!(k.matches("100/100@g", "100"));
        assert!(!k.matches("100/5@g", "100"));
        assert!(Knob::Dns {
            interface: "i".into(),
            alias: "a".into()
        }
        .matches("1.1.1.1, 1.0.0.1", "1.1.1.1,1.0.0.1"));
        assert!(Knob::Bcd { name: "x".into() }.matches("Yes", "yes"));
    }

    #[test]
    fn powercfg_output_is_parsed() {
        let out = "Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)\n  Subgroup GUID: 2a737441-1930-4402-8d77-b2bebba308a3  (USB settings)\n    Power Setting GUID: 48e6b7a6-50f5-4782-a5d4-53bb8f07e226  (USB selective suspend setting)\n      Possible Setting Index: 000\n      Possible Setting Friendly Name: Disabled\n    Current AC Power Setting Index: 0x00000001\n    Current DC Power Setting Index: 0x00000000\n";
        assert_eq!(real::power_values(out), Some((1, 0)));
    }

    /// Read-only, on the real PC: the active plan and hibernation can be read.
    #[test]
    fn real_reads() {
        let g = real::active_scheme().unwrap();
        assert_eq!(g.len(), 36);
        assert!(real::get(&Knob::Hibernate).unwrap().is_some());
        let usb = real::get(&Knob::Power {
            subgroup: "2a737441-1930-4402-8d77-b2bebba308a3".into(),
            setting: "48e6b7a6-50f5-4782-a5d4-53bb8f07e226".into(),
        })
        .unwrap();
        if let Some(v) = usb {
            assert!(parse_power(&v).is_some(), "{v}");
        }
    }
}
