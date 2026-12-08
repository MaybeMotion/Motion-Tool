//! Open in Explorer and move to another drive. Recycling and deleting go
//! through [`delete`](crate::delete) like everywhere else.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use crate::safety::{Guard, Intent};
use crate::{Error, Result};

/// Opens Explorer with the item selected.
pub fn open_in_explorer(path: &Path) -> Result<()> {
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()?;
    Ok(())
}

/// Where `src` lands when moved into `dest_dir`.
pub fn move_target(src: &Path, dest_dir: &Path) -> Result<PathBuf> {
    let name = src
        .file_name()
        .ok_or_else(|| Error::Other(format!("{} has no name", src.display())))?;
    Ok(dest_dir.join(name))
}

/// Moves a file or folder into `dest_dir` (another drive or folder).
/// The source is checked by the guard like a deletion, since it disappears
/// from where it was. Refuses to overwrite anything.
pub fn move_to(src: &Path, dest_dir: &Path, guard: &Guard, dry_run: bool) -> Result<PathBuf> {
    guard
        .check(src, Intent::ExplicitFile)
        .map_err(|reason| Error::Protected {
            path: src.to_path_buf(),
            reason,
        })?;
    if !src.exists() {
        return Err(Error::Other(format!(
            "{} is no longer there",
            src.display()
        )));
    }
    let to = move_target(src, dest_dir)?;
    if to.exists() {
        return Err(Error::Other(format!("{} already exists", to.display())));
    }
    let (s, d) = (
        src.to_string_lossy().to_lowercase(),
        dest_dir.to_string_lossy().to_lowercase(),
    );
    if d.starts_with(&s) && (d.len() == s.len() || d.as_bytes()[s.len()] == b'\\') {
        return Err(Error::Other("can't move a folder into itself".into()));
    }
    if dry_run {
        return Ok(to);
    }
    std::fs::create_dir_all(dest_dir)?;
    // Same drive: a rename. Another drive: Windows copies, then removes the original.
    if std::fs::rename(src, &to).is_ok() {
        return Ok(to);
    }
    shell_move(src, dest_dir)?;
    if !to.exists() {
        return Err(Error::Other(format!(
            "the move didn't complete; {} is unchanged",
            src.display()
        )));
    }
    Ok(to)
}

fn shell_move(src: &Path, dest_dir: &Path) -> Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{
        SHFileOperationW, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOF_SILENT,
        FO_MOVE, SHFILEOPSTRUCTW,
    };
    let list = |p: &Path| {
        let mut v: Vec<u16> = p.as_os_str().to_string_lossy().encode_utf16().collect();
        v.extend([0, 0]);
        v
    };
    let (from, to) = (list(src), list(dest_dir));
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_MOVE,
        pFrom: PCWSTR(from.as_ptr()),
        pTo: PCWSTR(to.as_ptr()),
        fFlags: (FOF_NOCONFIRMATION | FOF_NOCONFIRMMKDIR | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if op.fAnyOperationsAborted.as_bool() {
        return Err(Error::Cancelled);
    }
    if rc != 0 {
        return Err(Error::Other(format!(
            "couldn't move {} (code {rc})",
            src.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::Locations;
    use crate::testutil::TempDir;

    #[test]
    fn moves_and_refuses() {
        let d = TempDir::new();
        let guard = Guard::new(&Locations {
            windows: d.path().join("Windows"),
            ..Default::default()
        });
        let src = d.path().join("big.bin");
        std::fs::write(&src, b"data").unwrap();
        let dest = d.path().join("elsewhere");
        // Dry run changes nothing.
        assert_eq!(
            move_to(&src, &dest, &guard, true).unwrap(),
            dest.join("big.bin")
        );
        assert!(src.exists() && !dest.exists());
        let to = move_to(&src, &dest, &guard, false).unwrap();
        assert!(to.exists() && !src.exists());
        // No overwriting.
        std::fs::write(&src, b"again").unwrap();
        assert!(move_to(&src, &dest, &guard, false).is_err());
        // Protected places stay put.
        std::fs::create_dir_all(d.path().join("Windows")).unwrap();
        std::fs::write(d.path().join("Windows").join("x.dll"), b"x").unwrap();
        assert!(matches!(
            move_to(
                &d.path().join("Windows").join("x.dll"),
                &dest,
                &guard,
                false
            ),
            Err(Error::Protected { .. })
        ));
        // Not into itself.
        let folder = d.path().join("f");
        std::fs::create_dir_all(&folder).unwrap();
        assert!(move_to(&folder, &folder.join("inner"), &guard, false).is_err());
    }
}
