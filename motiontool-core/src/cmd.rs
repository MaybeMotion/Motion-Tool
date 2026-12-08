//! Running Windows' own command-line tools quietly (no console window flashes).

use std::os::windows::process::CommandExt;
use std::process::Command;

use crate::{Error, Result};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a program and collects its output.
pub fn run(program: &str, args: &[&str]) -> Result<Output> {
    let out = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    Ok(Output {
        code: out.status.code().unwrap_or(-1),
        stdout: decode(&out.stdout),
        stderr: decode(&out.stderr),
    })
}

/// Runs a Windows PowerShell 5.1 script (present on every Windows 10/11).
/// Fails with the script's error text when it exits non-zero.
pub fn powershell(script: &str) -> Result<String> {
    // UTF-8 out, and stop on the first error so failures are failures.
    let full = format!(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; {script}"
    );
    let o = run(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &full,
        ],
    )?;
    if o.code != 0 {
        let msg = if o.stderr.trim().is_empty() {
            o.stdout
        } else {
            o.stderr
        };
        return Err(Error::Other(first_error_line(&msg)));
    }
    Ok(o.stdout)
}

/// Opens an https page in the default browser.
pub fn open_url(url: &str) -> Result<()> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    if !url.starts_with("https://") {
        return Err(Error::Other("only https pages are opened".into()));
    }
    let wide: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
    let h = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL) };
    // ShellExecute returns a value above 32 on success.
    if h.0 as usize <= 32 {
        return Err(Error::Other(format!("couldn't open {url}")));
    }
    Ok(())
}

/// Quotes text for a single-quoted PowerShell string.
pub fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn decode(b: &[u8]) -> String {
    String::from_utf8(b.to_vec()).unwrap_or_else(|_| String::from_utf8_lossy(b).into_owned())
}

/// PowerShell errors come with several lines of position info: keep the message.
fn first_error_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("At line") && !l.starts_with('+'))
        .unwrap_or("PowerShell failed")
        .to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoting() {
        assert_eq!(super::ps_quote("it's"), "'it''s'");
        assert_eq!(
            super::first_error_line("\r\nAt line:1 char:1\nAccess denied\n+ foo"),
            "Access denied"
        );
    }
}
