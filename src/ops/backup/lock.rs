//! One backup or restore of a tenant at a time, across processes.
//!
//! The lock is the file `.<tenant id>.lock` in the directory of the tenant's backups, held open for
//! the whole operation. The operating system frees it when the process ends, however it ends, so a
//! crash leaves no tenant locked, and the file is removed at the end.
//!
//! - Windows: the file is opened for this process alone and deleted when it is closed. A second
//!   open fails while it is held.
//! - Unix: an advisory lock on the open file. The holder removes the name before it lets go; a
//!   process that had the removed file open sees that the name is gone, or is another file, and
//!   starts again, so two processes never hold two files of the same name.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use super::BackupError;
use crate::tenant::TenantId;

/// Holds a tenant's lock until it is dropped.
#[derive(Debug)]
pub(crate) struct OperationLock {
    #[cfg(unix)]
    path: PathBuf,
    _file: File,
}

fn lock_path(dir: &Path, tenant: &TenantId) -> PathBuf {
    dir.join(format!(".{}.lock", tenant.as_str()))
}

#[cfg(any(unix, windows))]
fn io_error(e: &std::io::Error) -> BackupError {
    BackupError::Io(format!("operation lock: {}", e.kind()))
}

impl OperationLock {
    /// Takes the lock, or fails at once with [`BackupError::Busy`] while another operation has it.
    #[cfg(windows)]
    pub(crate) fn acquire(dir: &Path, tenant: &TenantId) -> Result<Self, BackupError> {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(lock_path(dir, tenant))
            .map(|file| Self { _file: file })
            .map_err(|e| match e.raw_os_error() {
                Some(ERROR_SHARING_VIOLATION) => BackupError::Busy(tenant.as_str().to_owned()),
                _ => io_error(&e),
            })
    }

    /// Takes the lock, or fails at once with [`BackupError::Busy`] while another operation has it.
    #[cfg(unix)]
    pub(crate) fn acquire(dir: &Path, tenant: &TenantId) -> Result<Self, BackupError> {
        use std::fs::TryLockError;
        use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
        const ATTEMPTS: usize = 16;
        let path = lock_path(dir, tenant);
        for _ in 0..ATTEMPTS {
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&path)
                .map_err(|e| io_error(&e))?;
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => {
                    return Err(BackupError::Busy(tenant.as_str().to_owned()));
                }
                Err(TryLockError::Error(e)) => return Err(io_error(&e)),
            }
            let held = file.metadata().map_err(|e| io_error(&e))?;
            let named = std::fs::symlink_metadata(&path);
            if named.is_ok_and(|n| n.dev() == held.dev() && n.ino() == held.ino()) {
                return Ok(Self { path, _file: file });
            }
        }
        Err(BackupError::Busy(tenant.as_str().to_owned()))
    }

    /// No lock is known for this platform, so nothing runs.
    #[cfg(not(any(unix, windows)))]
    pub(crate) fn acquire(_dir: &Path, tenant: &TenantId) -> Result<Self, BackupError> {
        Err(BackupError::Busy(tenant.as_str().to_owned()))
    }
}

#[cfg(unix)]
impl Drop for OperationLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path); // before the lock is freed with the file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_operation_per_tenant_and_no_file_left() {
        let dir = std::env::temp_dir().join(format!("tp-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (TenantId::new("a").unwrap(), TenantId::new("b").unwrap());
        let held = OperationLock::acquire(&dir, &a).unwrap();
        for _ in 0..2 {
            let refused = OperationLock::acquire(&dir, &a);
            assert!(matches!(refused, Err(BackupError::Busy(id)) if id == "a"));
        }
        let other = OperationLock::acquire(&dir, &b).expect("another tenant is not held");
        drop(held);
        drop(OperationLock::acquire(&dir, &a).expect("free again"));
        drop(other);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no file left");
        // A file a crash left behind holds nobody up.
        std::fs::write(lock_path(&dir, &a), "").unwrap();
        drop(OperationLock::acquire(&dir, &a).expect("a leftover is not a lock"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
