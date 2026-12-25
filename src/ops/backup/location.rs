//! Where the backups of a tenant are: in its own folder, or in one directory for all tenants.

use std::path::{Path, PathBuf};

use super::option_file::restrict;
use super::{BackupError, check_dir};
use crate::tenant::TenantId;
use crate::tenant_folder::{BACKUPS, TenantFolders};

/// Where backups are written and read.
///
/// A backup in the tenant's folder is on the same disk as the rest of that folder. It protects
/// against a mistake in the data, not against losing the disk: use
/// [`Directory`](Self::Directory) on another disk, or copy the files away, for that.
///
/// A folder the package makes is for the current user only. On Unix a tenant's folder of backups
/// that is there already and that the group or others can use is refused. The rights of a
/// [`Directory`](Self::Directory), and on Windows those of a folder that is there already, are the
/// operator's: they are not looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupLocation {
    /// One existing directory for every tenant (`TENANCY_PRO_BACKUP_DIR`). Never created.
    Directory(PathBuf),
    /// The default: `<base>/<tenant id>/backups` ([`TenantFolders::backups`]), created when it is
    /// first needed.
    TenantFolders(TenantFolders),
}

impl BackupLocation {
    /// The directory of `tenant`'s backups, existing and checked.
    pub(crate) fn dir_for(&self, tenant: &TenantId) -> Result<PathBuf, BackupError> {
        match self {
            Self::Directory(dir) => check_dir(dir).map(|()| dir.clone()),
            Self::TenantFolders(folders) => own_dir(folders, tenant),
        }
    }
}

fn own_dir(folders: &TenantFolders, tenant: &TenantId) -> Result<PathBuf, BackupError> {
    let io = |e: std::io::Error| BackupError::Io(format!("backup folder: {}", e.kind()));
    std::fs::create_dir_all(folders.folder(tenant)).map_err(io)?;
    let dir = folders.backups(tenant);
    match create_private(&dir) {
        Ok(()) => {
            // Windows: made before it can hold anything, or not kept.
            if let Err(err) = restrict(&dir) {
                let _ = std::fs::remove_dir(&dir);
                return Err(err);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => check_private(&dir)?,
        Err(e) => return Err(io(e)),
    }
    // A folder that is a link would put one tenant's backups in another's.
    let base = folders.base().canonicalize().map_err(io)?;
    let real = dir.canonicalize().map_err(io)?;
    if !real.is_dir() || real != base.join(tenant.as_str()).join(BACKUPS) {
        return Err(BackupError::UnsafePath(
            "the tenant's backup folder is a link or resolves elsewhere",
        ));
    }
    Ok(dir)
}

/// On Unix for the current user only: a backup holds everything the tenant's database holds.
fn create_private(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    std::fs::create_dir(dir)
}

/// Refuses a folder that the group or others can use.
#[cfg(unix)]
fn check_private(dir: &Path) -> Result<(), BackupError> {
    use std::os::unix::fs::PermissionsExt as _;
    let io = |e: std::io::Error| BackupError::Io(format!("backup folder: {}", e.kind()));
    let mode = dir.metadata().map_err(io)?.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(BackupError::UnsafePath(
            "the tenant's backup folder can be used by its group or by others; make it private \
             (chmod 700), because a backup holds everything the tenant's database holds",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_private(_dir: &Path) -> Result<(), BackupError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> (PathBuf, BackupLocation, TenantId) {
        let base = std::env::temp_dir().join(format!("tp-loc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let folders = BackupLocation::TenantFolders(TenantFolders::new(&base));
        (base, folders, TenantId::new("a").unwrap())
    }

    /// The folder, read back with `icacls`, has one access entry.
    #[cfg(windows)]
    #[test]
    fn a_new_folder_is_for_the_current_user_only() {
        let (base, location, tenant) = scratch("acl");
        let dir = location.dir_for(&tenant).unwrap();
        let icacls = super::super::option_file::system_tool("icacls.exe").unwrap();
        for path in [dir.clone(), dir.join("a-1.sql")] {
            if path != dir {
                std::fs::write(&path, "x").unwrap(); // a file takes the folder's rights
            }
            let out = std::process::Command::new(&icacls).arg(&path).output();
            let text = String::from_utf8_lossy(&out.unwrap().stdout).into_owned();
            assert_eq!(text.matches(":(").count(), 1, "one access entry: {text}");
        }
        assert_eq!(location.dir_for(&tenant).unwrap(), dir, "and used again");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_folder_is_private_and_an_open_one_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let (base, location, tenant) = scratch("mode");
        let dir = location.dir_for(&tenant).unwrap();
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        location.dir_for(&tenant).expect("used again");
        for open in [0o750, 0o705, 0o770, 0o777] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(open)).unwrap();
            let refused = location.dir_for(&tenant);
            assert!(
                matches!(refused, Err(BackupError::UnsafePath(_))),
                "{open:o}: {refused:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
