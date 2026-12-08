//! Space Explorer: what's using the drive.
//!
//! * [`tree`]     – the scanned tree (compact, sizes rolled up, children largest first)
//! * [`mft`]      – fast scan straight from the NTFS Master File Table (admin)
//! * [`walk`]     – parallel folder walk (no admin needed; the fallback)
//! * [`treemap`]  – squarified treemap layout
//! * [`find`]     – largest files, filters, smart suggestions
//! * [`dupes`]    – duplicate finder (size → partial hash → full BLAKE3)
//! * [`actions`]  – open in Explorer, move to another drive
//!
//! Scanning only reads. Anything that removes files goes through
//! [`delete`](crate::delete) and the [`Guard`](crate::safety::Guard).

pub mod actions;
pub mod dupes;
pub mod find;
pub mod mft;
pub mod tree;
pub mod treemap;
pub mod walk;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};

pub use tree::{Id, Method, Tree, ROOT};

use crate::{elevation, Error, Result};

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub phase: &'static str,
    /// Files found so far.
    pub files: u64,
    pub current: String,
    pub fraction: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    /// `C:\`
    pub root: PathBuf,
    pub label: String,
    pub file_system: String,
    pub total: u64,
    pub free: u64,
    pub removable: bool,
}

impl Drive {
    pub fn letter(&self) -> char {
        self.root.to_string_lossy().chars().next().unwrap_or('?')
    }
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }
    pub fn ntfs(&self) -> bool {
        self.file_system.eq_ignore_ascii_case("NTFS")
    }
    /// "Local Disk (C:)"
    pub fn title(&self) -> String {
        let label = if self.label.is_empty() {
            if self.removable {
                "USB drive"
            } else {
                "Local Disk"
            }
        } else {
            &self.label
        };
        format!("{label} ({}:)", self.letter())
    }
}

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

/// Fixed and removable drives (no network or optical drives).
pub fn drives() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let w = walk::wide(&root);
        let ty = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
        if ty != DRIVE_FIXED && ty != DRIVE_REMOVABLE {
            continue;
        }
        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        if unsafe {
            GetVolumeInformationW(
                PCWSTR(w.as_ptr()),
                Some(&mut label),
                None,
                None,
                None,
                Some(&mut fs),
            )
        }
        .is_err()
        {
            continue; // empty card reader
        }
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        if unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(w.as_ptr()),
                Some(&mut avail),
                Some(&mut total),
                Some(&mut free),
            )
        }
        .is_err()
        {
            continue;
        }
        let s = |b: &[u16]| {
            String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
        };
        out.push(Drive {
            root: PathBuf::from(&root),
            label: s(&label),
            file_system: s(&fs),
            total,
            free,
            removable: ty == DRIVE_REMOVABLE,
        });
    }
    out
}

/// True for `C:\` (a whole drive) as opposed to a folder.
pub fn is_drive_root(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.len() <= 3 && s.as_bytes().get(1) == Some(&b':') && p.parent().is_none()
}

/// Scans a drive or folder: from the MFT when that's possible (admin, NTFS,
/// whole drive), otherwise by walking folders. A failed MFT read falls back to
/// the walk with a note.
pub fn scan(root: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(&Progress)) -> Result<Tree> {
    let root: PathBuf = if is_drive_root(root) {
        PathBuf::from(format!(
            "{}\\",
            root.to_string_lossy().trim_end_matches('\\')
        ))
    } else {
        root.to_path_buf()
    };
    let mut note = None;
    if is_drive_root(&root) && elevation::is_elevated() {
        match mft::scan(&root, cancel, progress) {
            Ok(t) if t.len() > 16 => return Ok(t),
            Ok(_) => {
                note =
                    Some("The fast scan found nothing; used the folder walk instead.".to_string())
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => {
                note = Some(format!(
                    "Fast scan unavailable ({e}); used the folder walk instead."
                ))
            }
        }
    }
    let mut t = walk::scan(&root, cancel, progress)?;
    if let Some(n) = note {
        tracing::warn!("{n}");
        t.notes.insert(0, n);
    }
    Ok(t)
}

// ---------------------------------------------------------------- file kinds

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Video,
    Audio,
    Image,
    Document,
    Archive,
    DiskImage,
    Installer,
    Program,
    Game,
    AiModel,
    Cache,
    Code,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 13] = [
        Kind::Video,
        Kind::Audio,
        Kind::Image,
        Kind::Document,
        Kind::Archive,
        Kind::DiskImage,
        Kind::Installer,
        Kind::Program,
        Kind::Game,
        Kind::AiModel,
        Kind::Cache,
        Kind::Code,
        Kind::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Video => "Video",
            Kind::Audio => "Audio",
            Kind::Image => "Images",
            Kind::Document => "Documents",
            Kind::Archive => "Archives",
            Kind::DiskImage => "Disk images & VMs",
            Kind::Installer => "Installers",
            Kind::Program => "Programs",
            Kind::Game => "Game data",
            Kind::AiModel => "AI models",
            Kind::Cache => "Caches & logs",
            Kind::Code => "Code & build",
            Kind::Other => "Other",
        }
    }

    pub fn of(name: &str) -> Kind {
        let ext = match name.rsplit_once('.') {
            Some((_, e)) if e.len() <= 12 => e.to_ascii_lowercase(),
            _ => return Kind::Other,
        };
        match ext.as_str() {
            "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "flv" | "ts" | "m2ts"
            | "mpg" | "mpeg" => Kind::Video,
            "mp3" | "flac" | "wav" | "aac" | "ogg" | "opus" | "m4a" | "wma" | "aiff" | "alac" => {
                Kind::Audio
            }
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "tif" | "tiff" | "raw"
            | "cr2" | "nef" | "arw" | "dng" | "psd" | "svg" | "ico" => Kind::Image,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "txt"
            | "md" | "rtf" | "epub" | "csv" => Kind::Document,
            "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "cab" | "tgz" => {
                Kind::Archive
            }
            "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "vdi" | "qcow2" | "wim" | "esd" | "avhdx" => {
                Kind::DiskImage
            }
            "msi" | "msix" | "msixbundle" | "appx" | "appxbundle" | "msp" => Kind::Installer,
            "exe" | "dll" | "sys" | "mui" | "ocx" | "drv" => Kind::Program,
            "pak" | "vpk" | "bsa" | "ba2" | "uasset" | "ucas" | "utoc" | "forge" | "bundle"
            | "assets" | "big" | "wad" | "rpf" | "pck" | "bin" | "minizip" | "ttpf" | "client"
            | "bank" | "bnk" | "wem" | "bk2" | "bik" | "mun" | "xvd" | "nbt" | "vdm" | "zipfs"
            | "cpk" | "arc" | "dat" => Kind::Game,
            "gguf" | "safetensors" | "ckpt" | "pt" | "pth" | "onnx" | "ggml" => Kind::AiModel,
            "dxcache" | "nvph" | "pso" | "cache" | "tmp" | "temp" | "log" | "etl" | "dmp"
            | "ldb" | "blob" => Kind::Cache,
            "rs" | "rlib" | "rmeta" | "pdb" | "obj" | "o" | "lib" | "a" | "js" | "py" | "pyc"
            | "java" | "class" | "jar" | "c" | "cpp" | "h" | "cs" | "go" | "node" | "map"
            | "incr" | "d" | "json" | "jsonl" | "xml" | "html" | "asar" | "so" | "pyd" | "vsix"
            | "nupkg" => Kind::Code,
            _ => Kind::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(Kind::of("Movie.MKV"), Kind::Video);
        assert_eq!(Kind::of("Win11_24H2.iso"), Kind::DiskImage);
        assert_eq!(Kind::of("setup.msi"), Kind::Installer);
        assert_eq!(Kind::of("pakchunk0-Windows.pak"), Kind::Game);
        assert_eq!(Kind::of("README"), Kind::Other);
    }

    #[test]
    fn drive_roots() {
        assert!(is_drive_root(Path::new(r"C:\")));
        assert!(!is_drive_root(Path::new(r"C:\Games")));
    }

    #[test]
    fn lists_drives() {
        let d = drives();
        assert!(d.iter().any(|d| d.letter() == 'C' && d.total > 0), "{d:?}");
    }
}
