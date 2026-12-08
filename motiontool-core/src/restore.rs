//! System Restore points.
//!
//! Created through WMI's `SystemRestore.CreateRestorePoint` (what PowerShell's
//! Checkpoint-Computer uses), which returns a language-independent status
//! code. Windows normally makes at most one restore point per 24 hours and
//! silently skips the rest, so the frequency limit is lifted just for the call
//! and put back right after.

use serde::Deserialize;

use crate::cmd::{powershell, ps_quote};
use crate::system::{Hive, RegValue, System, WindowsSystem};
use crate::{elevation, Error, Result};

const SR_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore";
const FREQ: &str = "SystemRestorePointCreationFrequency";

#[derive(Clone, Debug, PartialEq)]
pub struct RestorePoint {
    pub sequence: u32,
    pub description: String,
    /// Local time, e.g. "2026-12-06 14:03".
    pub created: String,
}

#[derive(Debug)]
pub enum Outcome {
    Created {
        description: String,
    },
    /// Dry run: says what would happen.
    WouldCreate {
        description: String,
    },
}

/// "MotionTool: Apply preset" (Windows cuts descriptions at 64 characters).
pub fn describe(what: &str) -> String {
    let d = format!("MotionTool: {what}");
    d.chars().take(64).collect()
}

pub fn create(what: &str, dry_run: bool) -> Result<Outcome> {
    let description = describe(what);
    if dry_run {
        return Ok(Outcome::WouldCreate { description });
    }
    if !elevation::is_elevated() {
        return Err(Error::NeedsAdmin);
    }
    let sys = WindowsSystem;
    let old = sys
        .get_value(Hive::LocalMachine, SR_KEY, FREQ)
        .ok()
        .flatten();
    let _ = sys.set_value(Hive::LocalMachine, SR_KEY, FREQ, &RegValue::Dword(0));
    // 12 = MODIFY_SETTINGS, 100 = BEGIN_SYSTEM_CHANGE.
    let script = format!(
        "$r = (Get-WmiObject -List -Namespace root\\default -Class SystemRestore).CreateRestorePoint({}, 12, 100); $r.ReturnValue",
        ps_quote(&description)
    );
    let result = powershell(&script);
    // Put the frequency limit back exactly as it was.
    let _ = match &old {
        Some(v) => sys.set_value(Hive::LocalMachine, SR_KEY, FREQ, v),
        None => sys.delete_value(Hive::LocalMachine, SR_KEY, FREQ),
    };
    let code: i64 = result?.trim().parse().unwrap_or(-1);
    match code {
        0 => {
            tracing::info!("restore point created: {description}");
            Ok(Outcome::Created { description })
        }
        // ERROR_SERVICE_DISABLED: System Protection is off for the system drive.
        1058 => Err(Error::ProtectionOff(system_drive())),
        c => Err(Error::Other(format!(
            "Windows couldn't create a restore point (code {c})"
        ))),
    }
}

pub fn system_drive() -> String {
    std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into())
}

/// Turns System Protection on for the system drive.
pub fn enable_protection(dry_run: bool) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    if !elevation::is_elevated() {
        return Err(Error::NeedsAdmin);
    }
    powershell(&format!(
        "Enable-ComputerRestore -Drive {}",
        ps_quote(&format!("{}\\", system_drive()))
    ))?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPoint {
    sequence_number: u32,
    description: Option<String>,
    creation_time: Option<String>,
}

/// Restore points, newest first. Needs admin.
pub fn list() -> Result<Vec<RestorePoint>> {
    if !elevation::is_elevated() {
        return Err(Error::NeedsAdmin);
    }
    let out = powershell(
        "@(Get-CimInstance -Namespace root\\default -ClassName SystemRestore | Select-Object SequenceNumber,Description,CreationTime) | ConvertTo-Json -Compress",
    )?;
    parse_list(&out)
}

fn parse_list(json: &str) -> Result<Vec<RestorePoint>> {
    let json = json.trim();
    if json.is_empty() {
        return Ok(Vec::new());
    }
    // One item comes back as an object, several as an array.
    let raw: Vec<RawPoint> = if json.starts_with('[') {
        serde_json::from_str(json)
    } else {
        serde_json::from_str(json).map(|p| vec![p])
    }
    .map_err(|e| Error::Parse {
        file: "restore point list".into(),
        msg: e.to_string(),
    })?;
    let mut points: Vec<RestorePoint> = raw
        .into_iter()
        .map(|r| RestorePoint {
            sequence: r.sequence_number,
            description: r.description.unwrap_or_default(),
            created: r
                .creation_time
                .as_deref()
                .map(dmtf_to_local)
                .unwrap_or_default(),
        })
        .collect();
    points.sort_by_key(|p| std::cmp::Reverse(p.sequence));
    Ok(points)
}

/// WMI's "20261206140312.123456-000" (UTC) → local "2026-12-06 14:03".
pub fn dmtf_to_local(s: &str) -> String {
    use chrono::{Local, NaiveDateTime, TimeZone, Utc};
    let Some(head) = s.get(..14) else {
        return s.to_string();
    };
    match NaiveDateTime::parse_from_str(head, "%Y%m%d%H%M%S") {
        Ok(n) => Utc
            .from_utc_datetime(&n)
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
        Err(_) => s.to_string(),
    }
}

/// Opens Windows' own System Restore window (to roll back to a point).
pub fn open_rstrui() -> Result<()> {
    std::process::Command::new("rstrui.exe").spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_one_or_many_points() {
        let one = r#"{"SequenceNumber":5,"Description":"MotionTool: test","CreationTime":"20261206140312.123456-000"}"#;
        let p = parse_list(one).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].sequence, 5);
        assert_eq!(p[0].created.len(), 16);
        let many = r#"[{"SequenceNumber":1,"Description":"a","CreationTime":null},{"SequenceNumber":2,"Description":null,"CreationTime":"x"}]"#;
        let p = parse_list(many).unwrap();
        assert_eq!(p.iter().map(|x| x.sequence).collect::<Vec<_>>(), vec![2, 1]);
        assert!(parse_list("").unwrap().is_empty());
    }

    #[test]
    fn descriptions_fit_windows_limit() {
        assert_eq!(describe("x"), "MotionTool: x");
        assert_eq!(describe(&"y".repeat(100)).chars().count(), 64);
    }
}
