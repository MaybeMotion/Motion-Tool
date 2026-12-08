//! Admin rights: is this process elevated, and relaunching elevated.
//!
//! MotionTool's manifest asks for `asInvoker`, and the app asks for admin
//! itself at launch (see `motiontool-ui/src/main.rs`). A `requireAdministrator`
//! manifest would make "No" on the UAC prompt mean "the app doesn't open at
//! all", but the scanning views (Space Explorer, sizes, the installed apps
//! list) are meant to keep working without admin.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Relaunch {
    /// The elevated copy is starting: this one should exit.
    Started,
    /// The user said No on the UAC prompt.
    Declined,
    Failed(String),
}

/// Quotes one command-line argument the way the C runtime reads it back.
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// Starts this exe again as administrator (shows the UAC prompt).
pub fn relaunch_elevated(args: &[String]) -> Relaunch {
    let Ok(exe) = std::env::current_exe() else {
        return Relaunch::Failed("can't find MotionTool.exe".into());
    };
    let file: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    let params: Vec<u16> = args
        .iter()
        .map(|a| quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Relaunch::Started,
        Err(e) => {
            if unsafe { GetLastError() } == ERROR_CANCELLED
                || e.code() == ERROR_CANCELLED.to_hresult()
            {
                Relaunch::Declined
            } else {
                Relaunch::Failed(e.message().to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::quote_arg;

    #[test]
    fn arguments_survive_quoting() {
        assert_eq!(quote_arg("--page"), "--page");
        assert_eq!(quote_arg(r"C:\My Files\x.toml"), r#""C:\My Files\x.toml""#);
        assert_eq!(quote_arg(r"C:\dir\"), r"C:\dir\");
        assert_eq!(quote_arg("a b\\"), "\"a b\\\\\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg(""), "\"\"");
    }
}
