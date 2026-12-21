//! The directory that holds every tenant SQLite file, pinned to its canonical location.
//!
//! Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/database/sqlite.rs

use std::fmt;
use std::path::{Path, PathBuf};

use super::SqliteError;

/// A canonical, existing directory. Every [`TenantFile`](super::TenantFile) lives directly inside it.
///
/// `Debug` prints no path, so a configured location can't reach a log through this type.
pub struct SqliteDirectory {
    configured: PathBuf,
    canonical: PathBuf,
}

impl SqliteDirectory {
    /// Resolves `directory`, which must be an absolute path to an existing directory.
    ///
    /// # Errors
    ///
    /// [`SqliteError::DirectoryNotAbsolute`], [`SqliteError::DirectoryUnavailable`] or
    /// [`SqliteError::DirectoryNotADirectory`].
    pub fn new(directory: &Path) -> Result<Self, SqliteError> {
        if !directory.is_absolute() {
            return Err(SqliteError::DirectoryNotAbsolute);
        }
        let canonical = std::fs::canonicalize(directory)
            .map_err(|error| SqliteError::DirectoryUnavailable(error.kind()))?;
        if !canonical.is_dir() {
            return Err(SqliteError::DirectoryNotADirectory);
        }
        Ok(Self {
            configured: directory.to_path_buf(),
            canonical,
        })
    }

    /// The canonical path of the directory.
    pub fn path(&self) -> &Path {
        &self.canonical
    }

    /// Fails with [`SqliteError::DirectoryMoved`] when the configured path now resolves somewhere
    /// else, such as after a symlink was repointed. Call before any file operation.
    ///
    /// # Errors
    ///
    /// [`SqliteError::DirectoryUnavailable`] when the path can't be resolved, or
    /// [`SqliteError::DirectoryMoved`] when it no longer matches the canonical path.
    pub fn ensure_unchanged(&self) -> Result<(), SqliteError> {
        let now = std::fs::canonicalize(&self.configured)
            .map_err(|error| SqliteError::DirectoryUnavailable(error.kind()))?;
        if now == self.canonical {
            Ok(())
        } else {
            Err(SqliteError::DirectoryMoved)
        }
    }
}

impl fmt::Debug for SqliteDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteDirectory").finish_non_exhaustive()
    }
}
