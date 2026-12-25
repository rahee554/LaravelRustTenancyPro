//! The error type for SQLite tenant files. Messages are fixed text: no path, no name, no password.
//!
//! Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/database/sqlite.rs

use std::fmt;

/// Why a SQLite tenant file or directory was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SqliteError {
    /// The configured directory is not an absolute path.
    DirectoryNotAbsolute,
    /// The configured directory could not be canonicalised. Carries the I/O error kind.
    DirectoryUnavailable(std::io::ErrorKind),
    /// The configured directory exists but is not a directory.
    DirectoryNotADirectory,
    /// The canonical directory changed after it was first resolved, such as a symlink repointed.
    DirectoryMoved,
    /// The file for a tenant would not be a plain file inside the directory: it is a symlink, a
    /// directory, has other hard links, or resolves elsewhere.
    OutsideDirectory,
    /// A filesystem operation failed. Carries the operation name and the I/O error kind only.
    Io {
        /// Short fixed name of the failed operation, such as `"inspect file"`.
        operation: &'static str,
        /// The kind of the underlying I/O error.
        kind: std::io::ErrorKind,
    },
    /// The connection's `main` database is not the expected tenant file.
    WrongMainFile,
    /// The directory has one folder per tenant, so a file cannot be found by its database name.
    NeedsTenant,
}

impl fmt::Display for SqliteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DirectoryNotAbsolute => f.write_str("sqlite directory must be an absolute path"),
            Self::DirectoryUnavailable(kind) => {
                write!(f, "sqlite directory can't be used ({kind:?})")
            }
            Self::DirectoryNotADirectory => f.write_str("sqlite directory isn't a directory"),
            Self::DirectoryMoved => {
                f.write_str("sqlite directory resolves to a different location than at startup")
            }
            Self::OutsideDirectory => {
                f.write_str("sqlite tenant file is not a plain file inside the sqlite directory")
            }
            Self::Io { operation, kind } => write!(f, "sqlite {operation} failed ({kind:?})"),
            Self::WrongMainFile => {
                f.write_str("sqlite connection is not attached to the expected tenant file")
            }
            Self::NeedsTenant => f.write_str(
                "sqlite directory has a folder per tenant: use TenantFile::for_tenant, or \
                 SqliteDirectory::flat for files side by side",
            ),
        }
    }
}

impl std::error::Error for SqliteError {}
