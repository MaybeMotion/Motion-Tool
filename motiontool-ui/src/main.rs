// No console window: MotionTool is a windowed app.
#![windows_subsystem = "windows"]

//! MotionTool: a Windows optimiser, drive cleaner and app installer, part of
//! the Motion suite. One portable exe; the engine lives in `motiontool-core`.
//!
//! Command line:
//! * `--no-elevate`     – don't ask for admin at start (run read-only).
//! * `--page <name>`    – open on a page: fresh, apps, optimise, cleaner, space, uninstaller, startup, history, settings.
//! * `--profile <src>`  – open Fresh Install with a profile: a path, gist:<id>, a gist link or an https link.
//! * `--wait-instance`  – wait for a closing copy to finish (used by "Restart as admin").
//! * `--version`

mod app;
mod brand;
mod brand_draw;
mod icons;
mod look;
mod pages;
#[cfg(feature = "testhook")]
mod testhook;
mod ui;

use std::time::{Duration, Instant};

use eframe::egui;
use motiontool_core::{elevation, settings::Settings};

pub const APP_NAME: &str = "MotionTool";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const INSTANCE: &str = "MotionTool.SingleInstance";

/// Test copies (MOTIONTOOL_TEST_OFFSCREEN=1) open off-screen, never ask for
/// admin, skip the single-instance lock and never write shared settings.
pub fn test_offscreen() -> bool {
    std::env::var_os("MOTIONTOOL_TEST_OFFSCREEN").is_some()
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        print_out(&format!("{APP_NAME} {VERSION}\n"));
        return Ok(());
    }
    motiontool_core::logging::init();
    install_crash_report();
    tracing::info!("{APP_NAME} {VERSION} starting, elevated: {}", elevation::is_elevated());

    let settings = Settings::load();
    let page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).and_then(|s| app::Route::from_slug(s));
    let start_profile = args.iter().position(|a| a == "--profile").and_then(|i| args.get(i + 1)).cloned();

    // Ask for admin once, at start. "No" keeps this copy running read-only.
    let mut declined = false;
    let skip = test_offscreen() || args.iter().any(|a| a == "--no-elevate") || !settings.elevate_at_launch;
    if !skip && !elevation::is_elevated() {
        let mut pass = args.clone();
        pass.push("--wait-instance".into());
        match elevation::relaunch_elevated(&pass) {
            elevation::Relaunch::Started => return Ok(()),
            elevation::Relaunch::Declined => declined = true,
            elevation::Relaunch::Failed(e) => tracing::warn!("couldn't relaunch as admin: {e}"),
        }
    }

    if !test_offscreen() && !claim_instance(args.iter().any(|a| a == "--wait-instance")) {
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size([1300.0, 860.0])
        .with_min_inner_size([1000.0, 660.0])
        .with_transparent(true)
        .with_icon(brand::icon_data(64));
    if test_offscreen() {
        let w = std::env::var("MOTIONTOOL_TEST_WIDTH").ok().and_then(|v| v.parse().ok()).unwrap_or(1300.0);
        let h = std::env::var("MOTIONTOOL_TEST_HEIGHT").ok().and_then(|v| v.parse().ok()).unwrap_or(860.0);
        viewport = viewport.with_position([-4000.0, 40.0]).with_inner_size([w, h]);
    }
    let options = eframe::NativeOptions { viewport, centered: !test_offscreen(), ..Default::default() };
    eframe::run_native(APP_NAME, options, Box::new(move |cc| Ok(Box::new(app::ToolApp::new(cc, declined, page, start_profile)))))
}

/// One MotionTool at a time; a second launch brings the first forward.
/// With `wait`, gives a copy that's closing (Restart as admin) a few seconds to go.
fn claim_instance(wait: bool) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = format!("Local\\{INSTANCE}").encode_utf16().chain([0]).collect();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        unsafe {
            if let Ok(h) = CreateMutexW(None, true, PCWSTR(name.as_ptr())) {
                if GetLastError() != ERROR_ALREADY_EXISTS {
                    // Held for the life of the process.
                    return true;
                }
                let _ = CloseHandle(h);
            }
        }
        if !wait || Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // Bring the running copy forward instead.
    motion_ui::win::claim_single_instance(INSTANCE, APP_NAME)
}

fn print_out(text: &str) {
    use std::io::Write;
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        let _ = f.write_all(text.replace('\n', "\r\n").as_bytes());
    } else {
        let _ = std::io::stdout().write_all(text.as_bytes());
    }
}

/// If something goes badly wrong, say so (instead of vanishing) and keep the details.
fn install_crash_report() {
    std::panic::set_hook(Box::new(|info| {
        let dir = motiontool_core::paths::data_dir();
        let log = dir.join("crash.log");
        let text = format!("{APP_NAME} {VERSION} stopped\n{info}\n{}\n", std::backtrace::Backtrace::force_capture());
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&log, text);
        tracing::error!("crash: {info}");
        motion_ui::win::warn(APP_NAME, &format!("{APP_NAME} ran into a problem and has to close.\n\nDetails were saved to:\n{}", log.display()));
    }));
}
