//! One-off repairs (reset Windows Update, reset the network stack, SFC + DISM,
//! reinstall winget) and shortcuts to Windows' classic control panels.
//!
//! These aren't tweaks: they put Windows components back to a clean state,
//! so there's nothing to "undo". Each says exactly what it runs, nothing is
//! deleted (Windows Update's caches are renamed, not removed), and dry run
//! only lists the commands.

use crate::meta::Risk;
use crate::{cmd, Error, Result};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub risk: Risk,
    /// Roughly how long it takes.
    pub duration: &'static str,
    pub restart: bool,
    /// The commands, as shown to the user before anything runs.
    pub commands: &'static [&'static str],
}

pub const FIXES: &[Fix] = &[
    Fix {
        id: "windows-update",
        name: "Reset Windows Update",
        description: "Stops the update services, sets aside the download cache and catalogue folders (renamed to .old, not deleted) and starts the services again. Fixes updates stuck downloading or failing with the same error.",
        risk: Risk::Moderate,
        duration: "About a minute",
        restart: false,
        commands: &[
            "net stop wuauserv / bits / cryptsvc / msiserver",
            r"rename %WINDIR%\SoftwareDistribution → SoftwareDistribution.old",
            r"rename %WINDIR%\System32\catroot2 → catroot2.old",
            "net start wuauserv / bits / cryptsvc / msiserver",
        ],
    },
    Fix {
        id: "network",
        name: "Reset network stack",
        description: "Resets Winsock and TCP/IP to Windows' defaults and clears the DNS cache. Fixes 'connected, no internet' and broken networking after VPN or security software. Static IP addresses and some VPN adapters may need setting up again.",
        risk: Risk::Moderate,
        duration: "A few seconds, then restart",
        restart: true,
        commands: &["netsh winsock reset", "netsh int ip reset", "ipconfig /flushdns"],
    },
    Fix {
        id: "system-files",
        name: "Repair system files (DISM + SFC)",
        description: "DISM repairs Windows' component store from Windows Update, then System File Checker replaces any damaged system files from it. Safe; it only restores Microsoft's own files.",
        risk: Risk::Safe,
        duration: "10 to 30 minutes",
        restart: false,
        commands: &["DISM /Online /Cleanup-Image /RestoreHealth", "sfc /scannow"],
    },
    Fix {
        id: "winget",
        name: "Reinstall winget",
        description: "Re-registers App Installer, or installs the latest winget from Microsoft's GitHub after checking it's signed by Microsoft. Fixes 'winget isn't recognised' on a fresh Windows.",
        risk: Risk::Safe,
        duration: "Under a minute",
        restart: false,
        commands: &["Add-AppxPackage -RegisterByFamilyName Microsoft.DesktopAppInstaller_8wekyb3d8bbwe", "(or) install the signed release from github.com/microsoft/winget-cli"],
    },
];

pub fn get(id: &str) -> Option<&'static Fix> {
    FIXES.iter().find(|f| f.id == id)
}

/// Classic control panels: (name, program, argument).
pub const PANELS: &[(&str, &str, &str)] = &[
    ("Control Panel", "control.exe", ""),
    ("Network Connections", "control.exe", "ncpa.cpl"),
    ("Power Options", "control.exe", "powercfg.cpl"),
    ("Sound", "control.exe", "mmsys.cpl"),
    ("System Properties", "control.exe", "sysdm.cpl"),
    ("User Accounts", "netplwiz.exe", ""),
    ("Device Manager", "control.exe", "hdwwiz.cpl"),
    ("Programs and Features", "control.exe", "appwiz.cpl"),
];

pub fn open_panel(name: &str) -> Result<()> {
    let (_, prog, arg) = PANELS
        .iter()
        .find(|p| p.0 == name)
        .ok_or_else(|| Error::Other(format!("no panel {name}")))?;
    let mut c = std::process::Command::new(prog);
    if !arg.is_empty() {
        c.arg(arg);
    }
    c.spawn()?;
    Ok(())
}

fn step(log: &mut Vec<String>, program: &str, args: &[&str]) -> Result<i32> {
    let o = cmd::run(program, args)?;
    log.push(format!("{program} {} → exit {}", args.join(" "), o.code));
    Ok(o.code)
}

/// Runs a fix. Returns what was done, line by line.
pub fn run(id: &str, dry_run: bool, mut progress: impl FnMut(&str)) -> Result<Vec<String>> {
    let fix = get(id).ok_or_else(|| Error::Other(format!("no fix \"{id}\"")))?;
    if dry_run {
        return Ok(fix
            .commands
            .iter()
            .map(|c| format!("Would run: {c}"))
            .collect());
    }
    if !crate::elevation::is_elevated() {
        return Err(Error::NeedsAdmin);
    }
    let mut log = Vec::new();
    match id {
        "windows-update" => {
            const SERVICES: [&str; 4] = ["wuauserv", "bits", "cryptsvc", "msiserver"];
            progress("Stopping the update services…");
            for s in SERVICES {
                step(&mut log, "net.exe", &["stop", s, "/y"])?; // not running is fine
            }
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            for dir in [
                format!(r"{windir}\SoftwareDistribution"),
                format!(r"{windir}\System32\catroot2"),
            ] {
                let from = std::path::PathBuf::from(&dir);
                if from.exists() {
                    let to = std::path::PathBuf::from(format!("{dir}.old-{stamp}"));
                    progress(&format!("Setting aside {}…", from.display()));
                    match std::fs::rename(&from, &to) {
                        Ok(()) => {
                            log.push(format!("Renamed {} → {}", from.display(), to.display()))
                        }
                        Err(e) => log.push(format!(
                            "Couldn't rename {} ({e}); left as is",
                            from.display()
                        )),
                    }
                }
            }
            progress("Starting the update services…");
            for s in SERVICES {
                step(&mut log, "net.exe", &["start", s])?;
            }
        }
        "network" => {
            progress("Resetting Winsock and TCP/IP…");
            step(&mut log, "netsh.exe", &["winsock", "reset"])?;
            step(&mut log, "netsh.exe", &["int", "ip", "reset"])?;
            step(&mut log, "ipconfig.exe", &["/flushdns"])?;
            log.push("Restart the PC to finish.".into());
        }
        "system-files" => {
            progress("DISM: repairing the component store (this takes a while)…");
            let d = step(
                &mut log,
                "dism.exe",
                &["/Online", "/Cleanup-Image", "/RestoreHealth"],
            )?;
            if d != 0 {
                log.push("DISM reported a problem; see %WINDIR%\\Logs\\DISM\\dism.log".into());
            }
            progress("SFC: checking system files…");
            let s = step(&mut log, "sfc.exe", &["/scannow"])?;
            log.push(
                if s == 0 { "System File Checker finished. Details: %WINDIR%\\Logs\\CBS\\CBS.log" } else { "System File Checker found problems it couldn't fix all of. Details: %WINDIR%\\Logs\\CBS\\CBS.log" }
                    .into(),
            );
        }
        "winget" => {
            progress("Repairing winget…");
            log.push(crate::apps::winget::repair(false)?);
        }
        _ => unreachable!(),
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_lists_commands_and_runs_nothing() {
        for f in FIXES {
            let out = run(f.id, true, |_| {}).unwrap();
            assert_eq!(out.len(), f.commands.len());
            assert!(out.iter().all(|l| l.starts_with("Would run")));
        }
        assert!(run("nope", true, |_| {}).is_err());
    }
}
