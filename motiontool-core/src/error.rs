use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("Windows: {0}")]
    Win(String),
    #[error("This needs administrator rights. Restart MotionTool as admin.")]
    NeedsAdmin,
    #[error("Blocked: {path} is protected ({reason})")]
    Protected { path: PathBuf, reason: String },
    #[error("System Protection is off for {0}. Turn it on to create restore points.")]
    ProtectionOff(String),
    #[error("Cancelled")]
    Cancelled,
    #[error("Couldn't read {file}: {msg}")]
    Parse { file: String, msg: String },
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Other(String),
}

impl From<windows::core::Error> for Error {
    fn from(e: windows::core::Error) -> Self {
        // Access denied almost always means "not elevated".
        if e.code() == windows::Win32::Foundation::E_ACCESSDENIED {
            return Error::NeedsAdmin;
        }
        Error::Win(format!(
            "{} (0x{:08X})",
            e.message().trim(),
            e.code().0 as u32
        ))
    }
}

pub type Result<T> = std::result::Result<T, Error>;
