//! The life of a backup file before it is complete: `<name>.sql.partial` until `mysqldump` has
//! succeeded and the file is synced, then `<name>.sql`. A restore only reads `*.sql`, so a
//! half-written dump can never be loaded, and a guard removes the partial file when the backup is
//! cancelled or fails.

use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::BackupError;

const TAIL: u64 = 4096;
const TRAILER: &str = "-- Dump completed";

/// The partial file name for the final `<name>.sql`: `<name>.sql.partial`.
pub(crate) fn partial_path(final_path: &Path) -> PathBuf {
    let mut name = final_path.as_os_str().to_owned();
    name.push(".partial");
    PathBuf::from(name)
}

/// Removes the partial file on drop unless it was published.
pub(crate) struct Partial {
    path: PathBuf,
    armed: bool,
}

impl Partial {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    /// Removes the partial file now and reports a failure, instead of leaving it to `Drop`.
    pub(crate) fn discard(mut self) -> Result<(), String> {
        self.armed = false;
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.kind().to_string()),
            _ => Ok(()),
        }
    }

    /// Gives the file its final name without ever overwriting an existing file: a hard link fails
    /// if the name exists. Where hard links are unavailable it falls back to a rename. Returns the
    /// reason the partial name could not be removed afterwards, if any.
    pub(crate) fn publish(mut self, final_path: &Path) -> Result<Option<String>, BackupError> {
        match std::fs::hard_link(&self.path, final_path) {
            Ok(()) => {
                self.armed = false;
                Ok(std::fs::remove_file(&self.path)
                    .err()
                    .map(|e| e.kind().to_string()))
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(BackupError::AlreadyExists),
            Err(_) => {
                // `rename` replaces an existing file on Unix, so refuse a taken name first.
                if final_path.symlink_metadata().is_ok() {
                    return Err(BackupError::AlreadyExists);
                }
                std::fs::rename(&self.path, final_path)
                    .map_err(|e| BackupError::Io(e.kind().to_string()))?;
                self.armed = false;
                Ok(None)
            }
        }
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path); // cancelled: nothing can report it now
        }
    }
}

/// True when the file's last non-empty line is `mysqldump`'s completion comment.
pub(crate) fn ends_complete(file: &mut File) -> Result<bool, BackupError> {
    let io = |e: std::io::Error| BackupError::Io(e.kind().to_string());
    let len = file.metadata().map_err(io)?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL)))
        .map_err(io)?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).map_err(io)?;
    let text = String::from_utf8_lossy(&tail);
    Ok(text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.starts_with(TRAILER)))
}
