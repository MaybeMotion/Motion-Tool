//! Where MotionTool keeps its files: `%APPDATA%\Motion\MotionTool`
//! (override with `MOTIONTOOL_DATA_DIR`, used by tests and test copies).

use std::path::{Path, PathBuf};

pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MOTIONTOOL_DATA_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Motion").join("MotionTool")
}

pub fn history_file() -> PathBuf {
    data_dir().join("history.toml")
}

pub fn settings_file() -> PathBuf {
    data_dir().join("settings.toml")
}

pub fn log_file() -> PathBuf {
    data_dir().join("motiontool.log")
}

/// Writes a file without ever leaving it half-written (temp file + rename).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Reads a text file, ignoring a UTF-8 BOM (Notepad adds one).
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let s = std::fs::read_to_string(path)?;
    Ok(s.trim_start_matches('\u{feff}').to_string())
}
