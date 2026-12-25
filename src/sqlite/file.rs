//! The file for one tenant database, proven to sit where its layout puts it inside the SQLite
//! directory.
//!
//! Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/database/sqlite.rs
//! The name comes from [`DatabaseName`], which already passed the identifier allow-list.

use std::fmt;
use std::path::{Path, PathBuf};

use super::directory::Layout;
use super::{SqliteDirectory, SqliteError};
use crate::tenant::{DatabaseName, TenantId};

/// The extension of a tenant database file.
pub const EXTENSION: &str = "sqlite";

/// `{database}.sqlite` for `database`. The allow-listed name has no separator and no dot, so the
/// result is always one plain path component.
fn file_name(database: &DatabaseName) -> String {
    format!("{}.{EXTENSION}", database.as_str())
}

/// The checked path of one tenant database file.
///
/// `Debug` prints no path.
pub struct TenantFile {
    path: PathBuf,
}

impl TenantFile {
    /// Builds the path of `tenant`'s file in `directory`, refusing an existing entry at that path
    /// that is not a plain, unlinked-elsewhere regular file:
    /// `<tenant id>/database/<database name>.sqlite`, or `<database name>.sqlite` in the
    /// [`flat`](SqliteDirectory::flat) layout.
    ///
    /// A missing file is accepted: SQLite creates it when the connection opens, once
    /// [`SqliteDirectory::create_folder`] has made its folder.
    ///
    /// # Errors
    ///
    /// [`SqliteError::DirectoryMoved`] or [`SqliteError::DirectoryUnavailable`] from
    /// [`SqliteDirectory::ensure_unchanged`]; [`SqliteError::OutsideDirectory`] for a Windows
    /// device name (`CON`, `nul`, `COM1`, ..., refused on every OS so behaviour is the same
    /// everywhere), a symlink, a directory, a file with other hard links, a file that resolves
    /// elsewhere, or a tenant folder that is a link or resolves elsewhere;
    /// [`SqliteError::Io`] when the entry can't be inspected.
    pub fn for_tenant(
        directory: &SqliteDirectory,
        tenant: &TenantId,
        database: &DatabaseName,
    ) -> Result<Self, SqliteError> {
        if crate::storage::path::is_reserved_name(database.as_str()) {
            return Err(SqliteError::OutsideDirectory);
        }
        Self::in_folder(&directory.folder_of(tenant)?, database)
    }

    /// The path of `database`'s file in a [`flat`](SqliteDirectory::flat) directory, where the
    /// database name alone decides it. Same checks as [`for_tenant`](Self::for_tenant).
    ///
    /// # Errors
    ///
    /// [`SqliteError::NeedsTenant`] in the default layout, and the errors of
    /// [`for_tenant`](Self::for_tenant).
    pub fn new(directory: &SqliteDirectory, database: &DatabaseName) -> Result<Self, SqliteError> {
        if directory.layout() != Layout::Flat {
            return Err(SqliteError::NeedsTenant);
        }
        if crate::storage::path::is_reserved_name(database.as_str()) {
            return Err(SqliteError::OutsideDirectory);
        }
        directory.ensure_unchanged()?;
        Self::in_folder(directory.path(), database)
    }

    fn in_folder(folder: &Path, database: &DatabaseName) -> Result<Self, SqliteError> {
        let path = folder.join(file_name(database));
        check_existing(&path, folder)?;
        Ok(Self { path })
    }

    /// The path of the file. Pass it to the driver; never log it.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Debug for TenantFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantFile").finish_non_exhaustive()
    }
}

/// Refuses any existing entry at `path` that is not a plain regular file whose canonical path is
/// `path` itself. Never follows a link: `symlink_metadata` is used first.
fn check_existing(path: &Path, directory: &Path) -> Result<(), SqliteError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(SqliteError::Io {
                operation: "inspect file",
                kind: error.kind(),
            });
        }
    };
    if !metadata.file_type().is_file() {
        return Err(SqliteError::OutsideDirectory);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.nlink() > 1 {
            return Err(SqliteError::OutsideDirectory);
        }
    }
    let canonical = std::fs::canonicalize(path).map_err(|error| SqliteError::Io {
        operation: "canonicalize file",
        kind: error.kind(),
    })?;
    if canonical.parent() != Some(directory) || canonical != path {
        return Err(SqliteError::OutsideDirectory);
    }
    Ok(())
}
