//! winget: availability and repair, install/upgrade/uninstall with progress,
//! what's installed, what has updates, and `winget show` for checking ids.
//!
//! Every call uses `--exact` ids and the `winget` source only.

use std::collections::HashMap;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::cmd::{powershell, run};
use crate::{Error, Result};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The installed winget version ("v1.29.380"), or None if winget is missing.
pub fn version() -> Option<String> {
    let o = run("winget", &["--version"]).ok()?;
    let v = o.stdout.trim().to_string();
    (o.code == 0 && v.starts_with('v')).then_some(v)
}

/// Makes winget available on a fresh Windows: registers App Installer if it's
/// present but not set up yet, else installs the latest App Installer release
/// from Microsoft's GitHub (signature checked by Windows on install).
pub fn repair(dry_run: bool) -> Result<String> {
    if let Some(v) = version() {
        return Ok(format!("winget {v} is already working"));
    }
    if dry_run {
        return Ok("Would register or install App Installer (winget)".into());
    }
    let _ = powershell("Add-AppxPackage -RegisterByFamilyName -MainPackage Microsoft.DesktopAppInstaller_8wekyb3d8bbwe");
    if let Some(v) = version() {
        return Ok(format!("winget {v} registered"));
    }
    let script = r#"
$ProgressPreference = 'SilentlyContinue'
$dir = Join-Path $env:TEMP 'MotionTool\winget'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$rel = Invoke-RestMethod -UseBasicParsing -Uri 'https://api.github.com/repos/microsoft/winget-cli/releases/latest' -Headers @{ 'User-Agent' = 'MotionTool' }
$bundle = $rel.assets | Where-Object { $_.name -like '*.msixbundle' } | Select-Object -First 1
$deps = $rel.assets | Where-Object { $_.name -eq 'DesktopAppInstaller_Dependencies.zip' } | Select-Object -First 1
if (-not $bundle) { throw 'No App Installer bundle in the latest winget release' }
$b = Join-Path $dir $bundle.name
Invoke-WebRequest -UseBasicParsing -Uri $bundle.browser_download_url -OutFile $b
$sig = Get-AuthenticodeSignature -LiteralPath $b
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notlike '*Microsoft Corporation*') { throw 'The App Installer download is not signed by Microsoft' }
$depPaths = @()
if ($deps) {
  $z = Join-Path $dir $deps.name
  Invoke-WebRequest -UseBasicParsing -Uri $deps.browser_download_url -OutFile $z
  Expand-Archive -LiteralPath $z -DestinationPath (Join-Path $dir 'deps') -Force
  $depPaths = Get-ChildItem (Join-Path $dir 'deps') -Recurse -Include *.appx,*.msix | Where-Object { $_.FullName -match 'x64' } | ForEach-Object { $_.FullName }
}
if ($depPaths.Count -gt 0) { Add-AppxPackage -Path $b -DependencyPath $depPaths } else { Add-AppxPackage -Path $b }
"#;
    powershell(script)?;
    version()
        .map(|v| format!("winget {v} installed"))
        .ok_or_else(|| {
            Error::Other("winget still isn't available after installing App Installer".into())
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Install,
    Upgrade,
    Uninstall,
}

/// The arguments for one winget call.
pub fn args(verb: Verb, id: &str) -> Vec<String> {
    let mut a: Vec<String> = match verb {
        Verb::Install => vec!["install".into()],
        Verb::Upgrade => vec!["upgrade".into()],
        Verb::Uninstall => vec!["uninstall".into()],
    };
    a.extend([
        "--id".into(),
        id.into(),
        "--exact".into(),
        "--source".into(),
        "winget".into(),
        "--silent".into(),
    ]);
    if verb != Verb::Uninstall {
        a.push("--accept-package-agreements".into());
    }
    a.push("--accept-source-agreements".into());
    a
}

/// What winget reported, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    AlreadyInstalled,
    NoUpdate,
    RebootRequired,
    Failed(String),
}

/// winget exit codes (HRESULTs) we explain; others show winget's own message.
pub fn explain(code: i32, output: &str) -> Outcome {
    let c = code as u32;
    match c {
        0 => Outcome::Ok,
        0x8A15_0061 => Outcome::AlreadyInstalled,
        0x8A15_002B => Outcome::NoUpdate,
        0x8A15_0109 => Outcome::RebootRequired,
        0x8A15_0014 => Outcome::Failed("winget couldn't find this package (check the id)".into()),
        0x8A15_0011 => Outcome::Failed(
            "the download didn't match its published hash, so it wasn't installed".into(),
        ),
        0x8A15_0101 => Outcome::Failed("the app is running: close it and try again".into()),
        0x8A15_0102 => Outcome::Failed(
            "another installation is in progress: try again when it finishes".into(),
        ),
        0x8A15_0104 => Outcome::Failed("not enough disk space".into()),
        _ => {
            let msg = last_message(output);
            Outcome::Failed(if msg.is_empty() {
                format!("winget error 0x{c:08X}")
            } else {
                format!("{msg} (0x{c:08X})")
            })
        }
    }
}

/// The last line of winget output that says something (not a progress bar).
fn last_message(out: &str) -> String {
    out.split(['\r', '\n'])
        .map(str::trim)
        .rfind(|l| {
            !l.is_empty()
                && !l.contains('\u{2588}')
                && !l.contains('\u{2592}')
                && !matches!(*l, "-" | "\\" | "|" | "/")
        })
        .unwrap_or("")
        .to_string()
}

/// What a line of winget output tells us about progress.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Downloading(Option<f32>),
    Verified,
    Installing,
    Message(String),
}

fn to_bytes(n: f64, unit: &str) -> f64 {
    match unit {
        "KB" => n * 1024.0,
        "MB" => n * 1024.0 * 1024.0,
        "GB" => n * 1024.0 * 1024.0 * 1024.0,
        _ => n,
    }
}

/// Reads one line (or carriage-return update) of winget's output.
pub fn parse_progress(line: &str) -> Option<Progress> {
    let l = line.trim();
    if l.is_empty() {
        return None;
    }
    // "  \u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2592}\u{2592}\u{2592}  12.0 MB / 50.0 MB"
    if let Some((a, b)) = l.rsplit_once(" / ") {
        let left: Vec<&str> = a.split_whitespace().collect();
        let right: Vec<&str> = b.split_whitespace().collect();
        if left.len() >= 2 && right.len() >= 2 {
            if let (Ok(x), Ok(y)) = (left[left.len() - 2].parse::<f64>(), right[0].parse::<f64>()) {
                let (bx, by) = (to_bytes(x, left[left.len() - 1]), to_bytes(y, right[1]));
                if by > 0.0 {
                    return Some(Progress::Downloading(
                        Some((bx / by).clamp(0.0, 1.0) as f32),
                    ));
                }
            }
        }
    }
    // "  \u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2592}\u{2592}\u{2592}  42%"
    if let Some(p) = l
        .strip_suffix('%')
        .and_then(|s| s.split_whitespace().last())
        .and_then(|n| n.parse::<f32>().ok())
    {
        return Some(Progress::Downloading(Some((p / 100.0).clamp(0.0, 1.0))));
    }
    if l.starts_with("Downloading ") {
        return Some(Progress::Downloading(None));
    }
    if l.starts_with("Successfully verified installer hash") {
        return Some(Progress::Verified);
    }
    if l.starts_with("Starting package install") || l.starts_with("Starting package uninstall") {
        return Some(Progress::Installing);
    }
    if l.contains('\u{2588}') || l.contains('\u{2592}') || matches!(l, "-" | "\\" | "|" | "/") {
        return None;
    }
    Some(Progress::Message(l.to_string()))
}

/// Runs winget, calling `on` with progress as it goes. Returns (exit code, all output).
pub fn run_with_progress(
    args: &[String],
    cancel: &dyn Fn() -> bool,
    on: &mut dyn FnMut(Progress),
) -> Result<(i32, String)> {
    let mut child = Command::new("winget")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let mut out = child
        .stdout
        .take()
        .ok_or_else(|| Error::Other("no output from winget".into()))?;
    let mut all = String::new();
    let mut pending = String::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = out.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = String::from_utf8_lossy(&buf[..n]);
        all.push_str(&chunk);
        pending.push_str(&chunk);
        while let Some(i) = pending.find(['\r', '\n']) {
            let line: String = pending.drain(..=i).collect();
            if let Some(p) = parse_progress(&line) {
                on(p);
            }
        }
        if cancel() {
            // Stopping winget mid-install can leave an installer running; we only
            // stop between apps, so just let this one finish.
        }
    }
    let status = child.wait()?;
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    all.push_str(&err);
    Ok((status.code().unwrap_or(-1), all))
}

#[derive(Deserialize)]
struct Export {
    #[serde(rename = "Sources", default)]
    sources: Vec<ExportSource>,
}

#[derive(Deserialize)]
struct ExportSource {
    #[serde(rename = "Packages", default)]
    packages: Vec<ExportPackage>,
}

#[derive(Deserialize)]
struct ExportPackage {
    #[serde(rename = "PackageIdentifier")]
    id: String,
    #[serde(rename = "Version", default)]
    version: Option<String>,
}

/// winget ids installed on this PC (lower-case id → version), via `winget export`.
pub fn installed() -> Result<HashMap<String, String>> {
    let file = std::env::temp_dir().join(format!(
        "motiontool-winget-export-{}.json",
        std::process::id()
    ));
    let f = file.to_string_lossy().to_string();
    let o = run(
        "winget",
        &[
            "export",
            "-o",
            &f,
            "--include-versions",
            "--source",
            "winget",
            "--disable-interactivity",
        ],
    )?;
    let text = std::fs::read_to_string(&file)
        .map_err(|_| Error::Other(format!("winget export failed: {}", last_message(&o.stdout))))?;
    let _ = std::fs::remove_file(&file);
    parse_export(&text)
}

pub fn parse_export(text: &str) -> Result<HashMap<String, String>> {
    let e: Export =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| Error::Parse {
            file: "winget export".into(),
            msg: e.to_string(),
        })?;
    Ok(e.sources
        .into_iter()
        .flat_map(|s| s.packages)
        .map(|p| (p.id.to_ascii_lowercase(), p.version.unwrap_or_default()))
        .collect())
}

/// Of the given ids, which have an update (lower-case id → available version), via `winget upgrade`.
pub fn upgrades(ids: &[&str]) -> Result<HashMap<String, String>> {
    let o = run(
        "winget",
        &[
            "upgrade",
            "--source",
            "winget",
            "--include-unknown",
            "--disable-interactivity",
        ],
    )?;
    Ok(parse_upgrades(&o.stdout, ids))
}

/// Finds each id's row in `winget upgrade`'s table: `Name  Id  Version  Available  Source`.
pub fn parse_upgrades(table: &str, ids: &[&str]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in table.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        for id in ids {
            if let Some(i) = toks.iter().position(|t| t.eq_ignore_ascii_case(id)) {
                // Version may be "< 1.2" (two tokens).
                let mut j = i + 1;
                if toks.get(j) == Some(&"<") || toks.get(j) == Some(&">") {
                    j += 1;
                }
                if let Some(avail) = toks.get(j + 1) {
                    if *avail != "winget" {
                        out.insert(id.to_ascii_lowercase(), avail.to_string());
                    }
                }
            }
        }
    }
    out
}

/// What `winget show` says about an id (to check a custom entry).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShowInfo {
    pub name: String,
    pub id: String,
    pub version: String,
    pub publisher: String,
    pub homepage: String,
    pub description: String,
    pub license: String,
}

pub fn show(id: &str) -> Result<ShowInfo> {
    let o = run(
        "winget",
        &[
            "show",
            "--id",
            id,
            "--exact",
            "--source",
            "winget",
            "--disable-interactivity",
        ],
    )?;
    parse_show(&o.stdout)
        .ok_or_else(|| Error::Other(format!("winget has no package with the id \"{id}\"")))
}

pub fn parse_show(text: &str) -> Option<ShowInfo> {
    let mut info = ShowInfo::default();
    for line in text.lines() {
        let l = line.trim_end();
        if let Some(rest) = l.strip_prefix("Found ") {
            let (name, id) = rest.rsplit_once(" [")?;
            info.name = name.trim().to_string();
            info.id = id.trim_end_matches(']').to_string();
        }
        let field = |k: &str| l.strip_prefix(k).map(|v| v.trim().to_string());
        if let Some(v) = field("Version:") {
            info.version = v;
        } else if let Some(v) = field("Publisher:") {
            info.publisher = v;
        } else if let Some(v) = field("Homepage:") {
            info.homepage = v;
        } else if let Some(v) = field("Description:") {
            info.description = v;
        } else if let Some(v) = field("License:") {
            info.license = v;
        }
    }
    (!info.id.is_empty()).then_some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_winget_progress() {
        assert_eq!(parse_progress("  \u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2592}\u{2592}\u{2592}\u{2592}  12.0 MB / 48.0 MB"), Some(Progress::Downloading(Some(0.25))));
        assert_eq!(parse_progress("  \u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}\u{2588}  1024 KB / 1.00 MB"), Some(Progress::Downloading(Some(1.0))));
        assert_eq!(parse_progress("  \u{2588}\u{2588}\u{2588}\u{2588}\u{2592}\u{2592}\u{2592}\u{2592}\u{2592}\u{2592}  40%"), Some(Progress::Downloading(Some(0.4))));
        assert_eq!(
            parse_progress("Downloading https://x/y.exe"),
            Some(Progress::Downloading(None))
        );
        assert_eq!(
            parse_progress("Successfully verified installer hash"),
            Some(Progress::Verified)
        );
        assert_eq!(
            parse_progress("Starting package install..."),
            Some(Progress::Installing)
        );
        assert_eq!(
            parse_progress("  \u{2592}\u{2592}\u{2592}\u{2592}\u{2592}\u{2592}\u{2592}\u{2592}  "),
            None
        );
        assert_eq!(parse_progress("\\"), None);
        assert_eq!(
            parse_progress("Successfully installed"),
            Some(Progress::Message("Successfully installed".into()))
        );
    }

    #[test]
    fn explains_exit_codes() {
        assert_eq!(explain(0, ""), Outcome::Ok);
        assert_eq!(
            explain(0x8A15_0061u32 as i32, ""),
            Outcome::AlreadyInstalled
        );
        assert_eq!(explain(0x8A15_002Bu32 as i32, ""), Outcome::NoUpdate);
        match explain(0x8A15_0999u32 as i32, "Downloading x\n  \u{2588}\u{2588}\u{2588}\u{2592} 1 MB / 2 MB\nInstaller failed with exit code: 1603\n") {
            Outcome::Failed(m) => assert!(m.starts_with("Installer failed with exit code: 1603"), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn builds_exact_silent_commands() {
        let a = args(Verb::Install, "Valve.Steam");
        assert_eq!(a[..3], ["install", "--id", "Valve.Steam"]);
        for f in ["--exact", "--silent", "--accept-package-agreements"] {
            assert!(a.iter().any(|x| x == f));
        }
        assert!(!args(Verb::Uninstall, "X.Y")
            .iter()
            .any(|x| x == "--accept-package-agreements"));
    }

    #[test]
    fn reads_export_upgrade_and_show() {
        let export = r#"{"$schema":"x","Sources":[{"Packages":[{"PackageIdentifier":"Git.Git","Version":"2.56.1"},{"PackageIdentifier":"Valve.Steam"}],"SourceDetails":{}}]}"#;
        let m = parse_export(export).unwrap();
        assert_eq!(m.get("git.git").map(String::as_str), Some("2.56.1"));
        assert!(m.contains_key("valve.steam"));

        let table = "Name        Id              Version   Available Source\n-------------------------------------------------------\nGit         Git.Git         2.55.0    2.56.1    winget\nSteam       Valve.Steam     < 2.10    2.10.91   winget\nVLC media player VideoLAN.VLC 3.0.24 winget\n2 upgrades available.";
        let u = parse_upgrades(table, &["Git.Git", "Valve.Steam", "VideoLAN.VLC"]);
        assert_eq!(u.get("git.git").map(String::as_str), Some("2.56.1"));
        assert_eq!(u.get("valve.steam").map(String::as_str), Some("2.10.91"));
        assert!(!u.contains_key("videolan.vlc"));

        let show = "Found Vesktop [Vencord.Vesktop]\nVersion: 1.7.2\nPublisher: Vencord\nHomepage: https://github.com/Vencord/Vesktop\nLicense: GPL-3.0\n";
        let s = parse_show(show).unwrap();
        assert_eq!(
            (s.name.as_str(), s.id.as_str(), s.publisher.as_str()),
            ("Vesktop", "Vencord.Vesktop", "Vencord")
        );
        assert_eq!(
            parse_show("No package found matching input criteria."),
            None
        );
    }

    /// Read-only check against the real winget, when it's installed.
    #[test]
    fn real_winget_show() {
        if version().is_none() {
            return;
        }
        let s = show("Git.Git").unwrap();
        assert_eq!(s.id, "Git.Git");
        assert!(show("MotionTool.DoesNotExist").is_err());
    }
}
