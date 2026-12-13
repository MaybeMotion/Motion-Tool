//! MotionTool's engine. Everything that changes the PC lives here, with no UI,
//! so the GUI (`motiontool-ui`) and the CLI (`motiontool-cli`) behave the same
//! and the risky parts are unit-tested.
//!
//! * [`apps`]      – the App Installer: catalogue, winget + official-download fallback, install queue.
//! * [`system`]    – the registry and services, behind a trait (real Windows or in-memory for tests).
//! * [`history`]   – every change records what it replaced, so it can be undone ("Undo selected" / "Undo all").
//! * [`restore`]   – System Restore points.
//! * [`safety`]    – paths that must never be touched.
//! * [`delete`]    – preview-then-delete, to the Recycle Bin by default.
//! * [`elevation`] – admin checks and the elevated relaunch.
//! * [`tweaks`]    – the tweak catalogue (tweaks.toml): state on this PC, apply and undo per tweak.
//! * [`power`]     – power plans (Ultimate Performance, MotionTool Gaming), switching recorded in History.
//! * [`dns`]       – DNS providers, per-adapter servers and a latency test.
//! * [`space`]     – Space Explorer: MFT or parallel scan, treemap, largest files, suggestions, duplicates.
//! * [`cleaner`]   – the Cleaner: sized rules for temp files and caches, Windows.old, DISM.
//! * [`uninstall`] – installed apps, running their own uninstallers, leftover scan and removal.
//! * [`startup`]   – startup apps (StartupApproved on/off through History) and services advice.
//! * [`profile`]   – profiles (*.motiontool.toml): format, checks, capture, files, USB sticks and gists.
//! * [`fresh`]     – the Fresh Install wizard: runtimes, what this PC has, the plan and running it.
//! * [`gpu`]       – graphics cards, driver versions and the maker's driver page.
//! * [`task`]      – long jobs off the UI thread, with progress and cancel.
//! * [`meta`]      – risk levels and the "what does this do" description every item carries.

pub mod apps;
pub mod bench;
pub mod cleaner;
pub mod cmd;
pub mod delete;
pub mod desktop;
pub mod dns;
pub mod elevation;
pub mod error;
pub mod fixes;
pub mod format;
pub mod fresh;
pub mod gpu;
pub mod history;
pub mod logging;
pub mod meta;
pub mod paths;
pub mod power;
pub mod procs;
pub mod profile;
pub mod restore;
pub mod safety;
pub mod settings;
pub mod shellicon;
pub mod space;
pub mod startup;
pub mod system;
pub mod task;
pub mod tweaks;
pub mod uninstall;

pub use error::{Error, Result};

pub const APP_NAME: &str = "MotionTool";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
pub(crate) mod testutil {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh folder under the system temp dir, deleted when dropped.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!(
                "motiontool-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
