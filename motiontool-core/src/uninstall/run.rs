//! Uninstalling through each app's own uninstaller.
//!
//! * MSI: `msiexec /x {product}` (`/qn /norestart` when quiet).
//! * QuietUninstallString when the app registered one and quiet is wanted.
//! * Inno Setup: `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`; NSIS: `/S`.
//! * Anything else opens its own window (you click through it).
//! * Store apps: `Remove-AppxPackage`.
//!
//! Many uninstallers copy themselves to Temp, start the copy and exit at once,
//! so "done" means the app's entry left Apps & features, not that the first
//! process ended.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::{App, Installer, Source};
use crate::system::{System, WindowsSystem};
use crate::{cmd, Error, Result};

/// The program and raw argument text from an UninstallString. Handles quoted
/// paths and unquoted ones with spaces (`C:\Program Files\X\uninst.exe /x`).
pub fn split_command(s: &str) -> Option<(String, String)> {
    let s = super::expand_env(s.trim());
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((rest[..end].to_string(), rest[end + 1..].trim().to_string()));
    }
    // Unquoted: the longest prefix ending in .exe that exists, else up to ".exe".
    let lower = s.to_lowercase();
    let mut best = None;
    let mut from = 0;
    while let Some(i) = lower[from..].find(".exe") {
        let end = from + i + 4;
        let cand = &s[..end];
        // An existing file wins (longest); otherwise the first ".exe" that ends a word.
        let ends_word = lower[end..].starts_with([' ', '\t']) || end == s.len();
        if Path::new(cand).is_file() || (best.is_none() && ends_word) {
            best = Some(end);
        }
        from = end;
    }
    let end = best.unwrap_or_else(|| s.find(' ').unwrap_or(s.len()));
    Some((s[..end].trim().to_string(), s[end..].trim().to_string()))
}

pub fn exe_path(s: &str) -> Option<PathBuf> {
    split_command(s).map(|(p, _)| PathBuf::from(p))
}

/// Lower-case file name of the uninstaller exe.
pub fn exe_name(s: &str) -> Option<String> {
    exe_path(s).and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
}

/// The uninstaller was made with NSIS (looks for its marker in the first 2 MB).
pub fn is_nsis(exe: &Path) -> bool {
    use std::io::Read;
    let Ok(f) = std::fs::File::open(exe) else { return false };
    let mut buf = Vec::new();
    if f.take(2 << 20).read_to_end(&mut buf).is_err() {
        return false;
    }
    buf.windows(8).any(|w| w == b"Nullsoft") || buf.windows(12).any(|w| w == b"NullsoftInst")
}

/// What will run for one app.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    Run { program: String, args: String, quiet: bool },
    Store { full_name: String },
}

impl Plan {
    pub fn describe(&self) -> String {
        match self {
            Plan::Run { program, args, quiet } => format!("{}{}{}", quote(program), if args.is_empty() { "" } else { " " }, args) + if *quiet { "" } else { "   (opens its own window)" },
            Plan::Store { full_name } => format!("Remove-AppxPackage {full_name}"),
        }
    }
    pub fn quiet(&self) -> bool {
        match self {
            Plan::Run { quiet, .. } => *quiet,
            Plan::Store { .. } => true,
        }
    }
}

fn quote(p: &str) -> String {
    if p.contains(' ') {
        format!("\"{p}\"")
    } else {
        p.to_string()
    }
}

/// How to uninstall `app`. `quiet` asks for no windows where the installer allows it.
pub fn plan(app: &App, quiet: bool) -> Result<Plan> {
    if app.source == Source::Store {
        let full = app.package_full_name.clone().ok_or_else(|| Error::Other("no package name".into()))?;
        return Ok(Plan::Store { full_name: full });
    }
    if app.cannot_remove {
        return Err(Error::Other(format!("{} can't be uninstalled here (it has no uninstaller)", app.name)));
    }
    if let Some(code) = &app.msi_product {
        let args = if quiet { format!("/x {code} /qn /norestart") } else { format!("/x {code}") };
        return Ok(Plan::Run { program: "msiexec.exe".into(), args, quiet });
    }
    if quiet {
        if let Some((program, args)) = app.quiet_uninstall.as_deref().and_then(split_command) {
            return Ok(Plan::Run { program, args, quiet: true });
        }
    }
    let (program, mut args) = app.uninstall.as_deref().and_then(split_command).ok_or_else(|| Error::Other("no uninstall command".into()))?;
    let mut is_quiet = false;
    if quiet {
        let extra = match app.installer {
            Installer::Inno => Some("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART"),
            Installer::Nsis => Some("/S"),
            _ => None,
        };
        if let Some(e) = extra {
            if !args.to_uppercase().contains(&e.split(' ').next().unwrap_or(e).to_uppercase()) {
                args = format!("{args} {e}").trim().to_string();
            }
            is_quiet = true;
        }
    }
    Ok(Plan::Run { program, args, quiet: is_quiet })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// Gone from Apps & features.
    Removed { restart_needed: bool },
    /// The uninstaller finished but the app is still listed (cancelled, or it needs a restart).
    StillListed,
    Failed(String),
    /// Dry run: what would have run.
    WouldRun(String),
}

/// Runs the plan and waits for the app to leave Apps & features. `cancel`
/// stops the waiting (the uninstaller itself is never killed).
pub fn uninstall(app: &App, plan: &Plan, dry_run: bool, cancel: &dyn Fn() -> bool) -> Outcome {
    if dry_run {
        return Outcome::WouldRun(plan.describe());
    }
    tracing::info!("uninstall {}: {}", app.name, plan.describe());
    match plan {
        Plan::Store { full_name } => match cmd::powershell(&format!("Remove-AppxPackage -Package {}", cmd::ps_quote(full_name))) {
            Ok(_) => Outcome::Removed { restart_needed: false },
            Err(e) => Outcome::Failed(e.to_string()),
        },
        Plan::Run { program, args, quiet } => {
            let mut c = Command::new(program);
            c.raw_arg(args);
            if *quiet {
                c.creation_flags(0x0800_0000); // no console window
            }
            let mut child = match c.spawn() {
                Ok(ch) => ch,
                Err(e) => return Outcome::Failed(format!("couldn't start {program}: {e}")),
            };
            let code = loop {
                if let Ok(Some(st)) = child.try_wait() {
                    break st.code().unwrap_or(-1);
                }
                if cancel() {
                    return Outcome::Failed("stopped waiting (the uninstaller may still be open)".into());
                }
                std::thread::sleep(Duration::from_millis(250));
            };
            let msi = program.to_lowercase().contains("msiexec");
            match code {
                1605 if msi => return Outcome::Removed { restart_needed: false }, // not installed
                1602 | 1223 => return Outcome::Failed("cancelled in the uninstaller".into()),
                _ => {}
            }
            let restart_needed = msi && (code == 3010 || code == 1641);
            if code != 0 && !restart_needed && msi {
                return Outcome::Failed(format!("Windows Installer stopped with code {code}"));
            }
            // Wait for the entry to go (child copies keep running after the first exits).
            let wait = if *quiet { 180 } else { 600 };
            let start = Instant::now();
            while still_listed(app) {
                if cancel() || start.elapsed() > Duration::from_secs(wait) {
                    return if restart_needed { Outcome::Removed { restart_needed } } else { Outcome::StillListed };
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Outcome::Removed { restart_needed }
        }
    }
}

/// The app's uninstall entry still exists.
pub fn still_listed(app: &App) -> bool {
    match (app.hive, &app.key) {
        (Some(h), Some(k)) => WindowsSystem.key_exists(h, k).unwrap_or(false),
        _ => app.package_full_name.as_ref().is_some_and(|f| {
            cmd::powershell(&format!("[bool](Get-AppxPackage | Where-Object PackageFullName -eq {})", cmd::ps_quote(f))).map(|o| o.trim().eq_ignore_ascii_case("true")).unwrap_or(false)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(uninstall: &str, installer: Installer) -> App {
        let mut a = super::super::parse_store(r#"{"n":"x","full":"x"}"#).remove(0);
        a.source = Source::Desktop;
        a.package_full_name = None;
        a.uninstall = Some(uninstall.into());
        a.installer = installer;
        a
    }

    #[test]
    fn splitting_commands() {
        assert_eq!(split_command(r#""C:\Program Files\7-Zip\Uninstall.exe""#), Some((r"C:\Program Files\7-Zip\Uninstall.exe".into(), "".into())));
        assert_eq!(split_command(r#""C:\a b\u.exe" /x --force"#), Some((r"C:\a b\u.exe".into(), "/x --force".into())));
        assert_eq!(split_command(r"MsiExec.exe /X{1234}"), Some(("MsiExec.exe".into(), "/X{1234}".into())));
        assert_eq!(split_command(r"C:\Program Files\No Quotes\uninst.exe /S"), Some((r"C:\Program Files\No Quotes\uninst.exe".into(), "/S".into())));
        assert_eq!(exe_name(r#""C:\Program Files\App\unins000.exe""#).as_deref(), Some("unins000.exe"));
    }

    #[test]
    fn quiet_switches_by_installer() {
        let p = plan(&app(r#""C:\Program Files\App\unins000.exe""#, Installer::Inno), true).unwrap();
        assert_eq!(p, Plan::Run { program: r"C:\Program Files\App\unins000.exe".into(), args: "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART".into(), quiet: true });
        let p = plan(&app(r#""C:\x\uninst.exe" /S"#, Installer::Nsis), true).unwrap();
        assert_eq!(p, Plan::Run { program: r"C:\x\uninst.exe".into(), args: "/S".into(), quiet: true }, "not added twice");
        let p = plan(&app(r#""C:\x\Update.exe" --uninstall"#, Installer::Other), true).unwrap();
        assert!(!p.quiet(), "unknown uninstallers open their own window");
        assert!(p.describe().ends_with("(opens its own window)"));

        let mut m = app("MsiExec.exe /I{23170F69-40C1-2702-2600-000001000000}", Installer::Msi);
        m.msi_product = Some("{23170F69-40C1-2702-2600-000001000000}".into());
        assert_eq!(plan(&m, true).unwrap(), Plan::Run { program: "msiexec.exe".into(), args: "/x {23170F69-40C1-2702-2600-000001000000} /qn /norestart".into(), quiet: true }, "/I (modify) becomes /x");
        assert_eq!(plan(&m, false).unwrap().describe(), "msiexec.exe /x {23170F69-40C1-2702-2600-000001000000}   (opens its own window)");

        let mut q = app(r#""C:\x\u.exe""#, Installer::Other);
        q.quiet_uninstall = Some(r#""C:\x\u.exe" /quiet"#.into());
        assert_eq!(plan(&q, true).unwrap(), Plan::Run { program: r"C:\x\u.exe".into(), args: "/quiet".into(), quiet: true });

        let mut none = app("", Installer::Other);
        none.uninstall = None;
        none.cannot_remove = true;
        assert!(plan(&none, true).is_err());
    }

    #[test]
    fn dry_run_runs_nothing() {
        let a = app(r#""C:\definitely\not\here.exe""#, Installer::Other);
        let p = plan(&a, false).unwrap();
        assert!(matches!(uninstall(&a, &p, true, &|| false), Outcome::WouldRun(_)));
    }
}
