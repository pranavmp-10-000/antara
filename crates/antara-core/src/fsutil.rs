//! Crash-safe file writes.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Result};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// Creates a new, empty file with a unique name in `dir`.
pub fn temp_file(dir: &Path) -> Result<(PathBuf, File)> {
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("{}-{n}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(&path)(e)),
        }
    }
}

/// Replaces `path` with `bytes` so that a crash leaves the old or the new
/// content, never a mixture. `tmp` must be on the same file system.
pub fn write_atomic(tmp: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let (temp, mut file) = temp_file(tmp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let done = written
        .map_err(Error::io(&temp))
        .and_then(|()| fs::rename(&temp, path).map_err(Error::io(path)));
    if done.is_err() {
        let _ = fs::remove_file(&temp);
    }
    done?;
    sync_parent(path)
}

/// Makes a rename in `path`'s directory durable.
pub fn sync_parent(path: &Path) -> Result<()> {
    // Windows cannot open directories as files; NTFS journals the rename.
    if cfg!(unix)
        && let Some(dir) = path.parent()
    {
        File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(Error::io(dir))?;
    }
    Ok(())
}

/// Creates a directory and its parents, and makes each new one durable.
pub fn create_dirs(dir: &Path) -> Result<()> {
    let new: Vec<&Path> = dir.ancestors().take_while(|d| !d.is_dir()).collect();
    fs::create_dir_all(dir).map_err(Error::io(dir))?;
    new.into_iter().rev().try_for_each(sync_parent)
}

/// Reads a file, or `None` if it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(path)(e)),
    }
}
