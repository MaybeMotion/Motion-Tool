//! The fallback for apps not on winget: download the vendor's own installer.
//!
//! * HTTPS only, and the URL and every redirect must stay on the entry's
//!   `domains` (redirects are followed by hand so each hop is checked).
//! * If the entry has a `sha256`, the file must match it.
//! * If the entry has a `signer`, the file's Authenticode signature must be
//!   valid and issued to that name (checked by Windows).
//! * The installer then runs silently with the entry's `silent_args`
//!   (or with its own window, if it has no silent mode).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::catalogue::{host_allowed, https_host, Fallback, InstallerKind};
use crate::cmd::{powershell, ps_quote};
use crate::{Error, Result};

const MAX_REDIRECTS: usize = 8;
/// Installers bigger than this are refused (a bad server can't fill the disk).
const MAX_SIZE: u64 = 4 * 1024 * 1024 * 1024;

/// Where downloads go: %TEMP%\MotionTool\downloads\<app id>\.
pub fn download_dir(app_id: &str) -> PathBuf {
    std::env::temp_dir()
        .join("MotionTool")
        .join("downloads")
        .join(app_id)
}

/// The installer's file name from its URL (percent-decoded, made safe).
pub fn file_name(url: &str, kind: InstallerKind) -> String {
    let last = url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path_segments()
                .and_then(|mut s| s.next_back().map(str::to_string))
        })
        .unwrap_or_default();
    let decoded = percent_decode(&last);
    let mut name: String = decoded
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " .-_()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    name = name.trim().trim_matches('.').to_string();
    let ext = match kind {
        InstallerKind::Exe => ".exe",
        InstallerKind::Msi => ".msi",
    };
    if name.is_empty() {
        name = "installer".into();
    }
    if !name.to_ascii_lowercase().ends_with(ext) {
        name.push_str(ext);
    }
    name
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && s.is_char_boundary(i + 3) {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Checks a URL against the entry's allowed domains.
pub fn check_url(url: &str, domains: &[String]) -> Result<()> {
    let host = https_host(url)
        .ok_or_else(|| Error::Other(format!("refused a non-https address: {url}")))?;
    if host_allowed(&host, domains) {
        Ok(())
    } else {
        Err(Error::Other(format!(
            "refused {host}: the download must come from {}",
            domains.join(", ")
        )))
    }
}

pub struct Fetched {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

/// Downloads the fallback installer, reporting (done, total) bytes.
pub fn fetch(
    app_id: &str,
    f: &Fallback,
    cancel: &dyn Fn() -> bool,
    on: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Fetched> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent(&format!("MotionTool/{}", crate::VERSION))
        .build();
    let mut current = f.url.clone();
    for _ in 0..=MAX_REDIRECTS {
        check_url(&current, &f.domains)?;
        match agent.get(&current).call() {
            Ok(resp) if (300..400).contains(&resp.status()) => {
                let loc = resp
                    .header("location")
                    .ok_or_else(|| Error::Other("the server redirected with no address".into()))?;
                current = url::Url::parse(&current)
                    .and_then(|b| b.join(loc))
                    .map_err(|e| Error::Other(format!("bad redirect: {e}")))?
                    .to_string();
            }
            Ok(resp) => {
                let length = resp
                    .header("content-length")
                    .and_then(|v| v.trim().parse::<u64>().ok());
                let dest = download_dir(app_id).join(file_name(&f.url, f.kind));
                return save(
                    resp.into_reader(),
                    length,
                    f.sha256.as_deref(),
                    &dest,
                    cancel,
                    on,
                );
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(Error::Other(format!("the vendor's server answered {code}")))
            }
            Err(ureq::Error::Transport(t)) => {
                return Err(Error::Other(format!("couldn't reach the download: {t}")))
            }
        }
    }
    Err(Error::Other("too many redirects".into()))
}

/// Streams `body` to `dest` (via a .part file), hashing as it goes.
pub fn save(
    mut body: impl Read,
    length: Option<u64>,
    sha256: Option<&str>,
    dest: &Path,
    cancel: &dyn Fn() -> bool,
    on: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Fetched> {
    if length.is_some_and(|l| l > MAX_SIZE) {
        return Err(Error::Other(
            "the installer is unreasonably large, so it wasn't downloaded".into(),
        ));
    }
    let part = dest.with_extension("part");
    let result = (|| {
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::File::create(&part)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut done = 0u64;
        let mut last = Instant::now();
        on(0, length);
        loop {
            if cancel() {
                return Err(Error::Cancelled);
            }
            let n = body
                .read(&mut buf)
                .map_err(|e| Error::Other(format!("the download was interrupted ({e})")))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > MAX_SIZE || length.is_some_and(|l| done > l) {
                return Err(Error::Other(
                    "the download is bigger than the server said, so it was stopped".into(),
                ));
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n])?;
            if last.elapsed() >= Duration::from_millis(120) {
                on(done, length);
                last = Instant::now();
            }
        }
        if length.is_some_and(|l| done != l) {
            return Err(Error::Other("the download stopped early; try again".into()));
        }
        file.flush()?;
        drop(file);
        on(done, length.or(Some(done)));
        let got = hex(&hasher.finalize());
        if let Some(want) = sha256 {
            if !got.eq_ignore_ascii_case(want.trim()) {
                return Err(Error::Other(
                    "the download didn't match its SHA-256, so it wasn't installed".into(),
                ));
            }
        }
        let _ = std::fs::remove_file(dest);
        std::fs::rename(&part, dest)?;
        Ok(Fetched {
            path: dest.to_path_buf(),
            size: done,
            sha256: got,
        })
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Windows' verdict on a file's Authenticode signature.
#[derive(Clone, Debug, PartialEq)]
pub struct Signature {
    pub status: String,
    pub subject: String,
}

pub fn signature(path: &Path) -> Result<Signature> {
    let script = format!(
        "$s = Get-AuthenticodeSignature -LiteralPath {}; \"$($s.Status)`n$($s.SignerCertificate.Subject)\"",
        ps_quote(&path.to_string_lossy())
    );
    let out = powershell(&script)?;
    let mut lines = out.lines();
    Ok(Signature {
        status: lines.next().unwrap_or("").trim().to_string(),
        subject: lines.next().unwrap_or("").trim().to_string(),
    })
}

/// The signature must be Valid and its subject must contain `signer`.
pub fn check_signature(sig: &Signature, signer: &str) -> Result<()> {
    if sig.status != "Valid" {
        return Err(Error::Other(format!(
            "the installer's signature isn't valid ({}), so it wasn't run",
            if sig.status.is_empty() {
                "unsigned"
            } else {
                &sig.status
            }
        )));
    }
    if !sig.subject.to_lowercase().contains(&signer.to_lowercase()) {
        return Err(Error::Other(format!(
            "the installer is signed by \"{}\", not {signer}, so it wasn't run",
            sig.subject
        )));
    }
    Ok(())
}

/// Checks a downloaded installer before it is run.
pub fn verify(file: &Fetched, f: &Fallback) -> Result<()> {
    if let Some(signer) = &f.signer {
        check_signature(&signature(&file.path)?, signer)?;
    }
    if f.signer.is_none() && f.sha256.is_none() {
        return Err(Error::Other(
            "this download has no hash or signer to check, so it won't be run".into(),
        ));
    }
    Ok(())
}

/// The program and arguments that run an installer.
pub fn command_line(path: &Path, f: &Fallback) -> (String, Vec<String>) {
    let p = path.to_string_lossy().to_string();
    match f.kind {
        InstallerKind::Msi => (
            "msiexec.exe".into(),
            vec!["/i".into(), p, "/qn".into(), "/norestart".into()],
        ),
        InstallerKind::Exe => (p, split_args(&f.silent_args)),
    }
}

/// Splits `/S /D="C:\x y"` style arguments (quotes group words).
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

/// What an installer's exit code means.
pub fn explain_exit(code: i32) -> std::result::Result<bool, String> {
    match code {
        0 => Ok(false),
        3010 | 1641 => Ok(true), // done, restart needed
        1602 => Err("the installer was cancelled".into()),
        1618 => Err("another installation is in progress: try again when it finishes".into()),
        1603 => Err("the installer failed (1603)".into()),
        c => Err(format!("the installer exited with code {c}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn fb(url: &str) -> Fallback {
        Fallback {
            url: url.into(),
            domains: vec!["cdn.jagex.com".into()],
            sha256: None,
            signer: Some("Jagex".into()),
            kind: InstallerKind::Exe,
            silent_args: String::new(),
        }
    }

    #[test]
    fn names_and_args() {
        assert_eq!(
            file_name(
                "https://cdn.jagex.com/Jagex%20Launcher%20Installer.exe",
                InstallerKind::Exe
            ),
            "Jagex Launcher Installer.exe"
        );
        assert_eq!(
            file_name("https://x.com/download?id=3", InstallerKind::Msi),
            "download.msi"
        );
        assert_eq!(
            file_name("https://x.com/a/..%2F..%2Fevil.exe", InstallerKind::Exe),
            "_.._evil.exe"
        );
        assert_eq!(
            split_args(r#"/S /D="C:\Program Files\X" --quiet"#),
            vec!["/S", r"/D=C:\Program Files\X", "--quiet"]
        );
        assert!(split_args("").is_empty());
        let (prog, a) = command_line(
            Path::new(r"C:\t\x.msi"),
            &Fallback {
                kind: InstallerKind::Msi,
                ..fb("https://cdn.jagex.com/x.msi")
            },
        );
        assert_eq!((prog.as_str(), a.len()), ("msiexec.exe", 4));
        assert_eq!(explain_exit(3010), Ok(true));
        assert!(explain_exit(1603).is_err());
    }

    #[test]
    fn urls_must_stay_on_vendor_domains() {
        let d = vec!["cdn.jagex.com".to_string()];
        assert!(check_url("https://cdn.jagex.com/x.exe", &d).is_ok());
        assert!(check_url("http://cdn.jagex.com/x.exe", &d).is_err());
        assert!(check_url("https://cdn.jagex.com.evil.net/x.exe", &d).is_err());
        assert!(check_url("https://jagex.com/x.exe", &d).is_err());
    }

    #[test]
    fn save_checks_size_and_hash() {
        let t = TempDir::new();
        let dest = t.path().join("x.exe");
        let body = b"hello installer".to_vec();
        let want = hex(&Sha256::digest(&body));
        let mut seen = Vec::new();
        let f = save(
            &body[..],
            Some(body.len() as u64),
            Some(&want),
            &dest,
            &|| false,
            &mut |d, _| seen.push(d),
        )
        .unwrap();
        assert_eq!(
            (f.size, f.sha256.as_str()),
            (body.len() as u64, want.as_str())
        );
        assert!(dest.exists() && !dest.with_extension("part").exists());
        assert_eq!(seen.last(), Some(&(body.len() as u64)));

        let bad = save(
            &body[..],
            None,
            Some(&"0".repeat(64)),
            &t.path().join("y.exe"),
            &|| false,
            &mut |_, _| {},
        );
        assert!(
            bad.is_err() && !t.path().join("y.exe").exists() && !t.path().join("y.part").exists()
        );

        let short = save(
            &body[..],
            Some(999),
            None,
            &t.path().join("z.exe"),
            &|| false,
            &mut |_, _| {},
        );
        assert!(short.is_err());

        let cancelled = save(
            &body[..],
            None,
            None,
            &t.path().join("c.exe"),
            &|| true,
            &mut |_, _| {},
        );
        assert!(matches!(cancelled, Err(Error::Cancelled)));
    }

    #[test]
    fn signatures() {
        let ok = Signature {
            status: "Valid".into(),
            subject: "CN=Jagex Limited, O=Jagex Limited".into(),
        };
        assert!(check_signature(&ok, "Jagex").is_ok());
        assert!(check_signature(&ok, "Riot").is_err());
        assert!(check_signature(
            &Signature {
                status: "NotSigned".into(),
                subject: String::new()
            },
            "Jagex"
        )
        .is_err());
        // A real signed Windows file, read-only.
        let notepad = std::path::Path::new(r"C:\Windows\System32\notepad.exe");
        if notepad.exists() {
            let s = signature(notepad).unwrap();
            assert!(!s.status.is_empty());
        }
    }
}
