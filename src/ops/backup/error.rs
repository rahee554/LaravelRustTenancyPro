//! The error type shared by backup and restore.

use std::fmt;
use std::time::Duration;

use crate::backend::BackendError;

/// Why a backup or restore could not run. Messages never contain a credential.
#[derive(Debug)]
pub enum BackupError {
    /// The tenant id is not a valid id.
    InvalidTenantId,
    /// No tenant has this id. Never falls back to another database.
    UnknownTenant(String),
    /// The application has no connection details for the tenant.
    NoConnection(String),
    /// The backend failed.
    Backend(BackendError),
    /// A host, user or database value is unusable for a tool argument.
    InvalidConnection(&'static str),
    /// The backup directory or file name is unsafe or missing.
    UnsafePath(&'static str),
    /// The backup file already exists. It is never overwritten or removed.
    AlreadyExists,
    /// A file operation failed.
    Io(String),
    /// The dump holds something `mysqldump` does not write, so it is not safe to feed to `mysql`.
    UnreadableDump(&'static str),
    /// The dump lacks the `-- Dump completed` line `mysqldump` writes last: it is a partial file.
    Incomplete,
    /// The tool ran past its deadline and was killed.
    Timeout(Duration),
    /// The operation failed and the partial file could not be removed either.
    CleanupFailed {
        /// The failure that ended the operation.
        original: String,
        /// Why the partial file stayed behind.
        cleanup: String,
    },
    /// The dump or client program was not found.
    ToolMissing(String),
    /// The tool ran and failed.
    ToolFailed {
        /// Program name.
        program: String,
        /// Exit status text.
        status: String,
        /// Scrubbed, truncated stderr.
        stderr: String,
    },
    /// `USE` or `CREATE DATABASE` in the dump names another database. `--force` cannot allow it.
    ForeignSwitch {
        /// The tenant's database.
        expected: String,
        /// The other databases (escaped).
        found: Vec<String>,
    },
    /// A statement in the dump names another database in a qualified name (`db.table`). Such a
    /// statement writes to that database whatever the connection's default is, so `--force`
    /// cannot allow it: `--force` only relaxes the `-- Database:` header comparison.
    ForeignReference {
        /// The tenant's database.
        expected: String,
        /// The other databases (escaped).
        found: Vec<String>,
    },
    /// The dump names other databases than the tenant's, and `--force` was not given.
    DatabaseMismatch {
        /// The tenant's database.
        expected: String,
        /// Names found in the dump (escaped).
        found: Vec<String>,
    },
    /// `tenant:restore` was not given `--confirm=<id>` equal to the tenant id.
    ConfirmationRequired(String),
    /// The tenant is active (serves requests) and `--live` was not given.
    TenantActive(String),
    /// The restore target is the central database.
    CentralDatabase(String),
    /// The tenant record names another database than the connection the restore would open.
    TargetMismatch {
        /// The database in the tenant record.
        record: String,
        /// The database of the tenant's connection.
        connection: String,
    },
    /// The pre-restore backup failed, so nothing was restored.
    PreRestoreBackupFailed(String),
    /// `--live` was given with `--no-backup`.
    LiveNeedsBackup,
}

impl fmt::Display for BackupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTenantId => f.write_str("invalid tenant id"),
            Self::UnknownTenant(id) => write!(f, "no tenant has the id `{id}`"),
            Self::NoConnection(id) => {
                write!(f, "no database connection is known for tenant `{id}`")
            }
            Self::Backend(err) => write!(f, "{err}"),
            Self::InvalidConnection(why) => write!(f, "unusable database connection: {why}"),
            Self::UnsafePath(why) => write!(f, "unsafe backup path: {why}"),
            Self::AlreadyExists => {
                f.write_str("the backup file already exists; it was left untouched")
            }
            Self::Io(msg) => write!(f, "file error: {msg}"),
            Self::UnreadableDump(why) => write!(f, "the dump is refused as unreadable: {why}"),
            Self::Incomplete => f.write_str(
                "the dump does not end with `-- Dump completed`; it is partial and was refused",
            ),
            Self::Timeout(limit) => {
                write!(f, "the tool ran longer than {limit:?} and was killed")
            }
            Self::CleanupFailed { original, cleanup } => write!(
                f,
                "{original}; the partial file could not be removed either ({cleanup})"
            ),
            Self::ToolMissing(p) => write!(f, "`{p}` was not found; install it or set its path"),
            Self::ToolFailed {
                program,
                status,
                stderr,
            } => {
                write!(f, "`{program}` failed ({status}): {stderr}")
            }
            Self::ForeignSwitch { expected, found } => write!(
                f,
                "the dump switches to {} but the tenant's database is `{expected}`; \
                 --force cannot change the target, dump without --databases instead",
                found.join(", ")
            ),
            Self::ForeignReference { expected, found } => write!(
                f,
                "the dump names tables in {} but the tenant's database is `{expected}`; \
                 --force cannot allow names qualified with another database (the scanner also \
                 reads `table.column` in a view or routine body this way)",
                found.join(", ")
            ),
            Self::DatabaseMismatch { expected, found } if found.is_empty() => write!(
                f,
                "the dump does not name a database; it is refused for `{expected}` without --force"
            ),
            Self::DatabaseMismatch { expected, found } => write!(
                f,
                "the dump targets {} but the tenant's database is `{expected}`; use --force to override",
                found.join(", ")
            ),
            Self::ConfirmationRequired(id) => write!(
                f,
                "restoring replaces the data of tenant `{id}`; pass --confirm={id} to proceed"
            ),
            Self::TenantActive(id) => write!(
                f,
                "tenant `{id}` is active and may be serving requests; suspend it (tenant:suspend), \
                 wait for TENANCY_PRO_CACHE_TTL, then restore, or pass --live"
            ),
            Self::CentralDatabase(name) => write!(
                f,
                "the restore target `{name}` is the central database; restore refused"
            ),
            Self::TargetMismatch { record, connection } => write!(
                f,
                "the tenant record names database `{record}` but its connection opens \
                 `{connection}`; restore refused"
            ),
            Self::PreRestoreBackupFailed(why) => write!(
                f,
                "the pre-restore backup failed, so nothing was restored: {why}"
            ),
            Self::LiveNeedsBackup => f.write_str(
                "--live needs the pre-restore backup; --no-backup is allowed only without --live",
            ),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<BackendError> for BackupError {
    fn from(err: BackendError) -> Self {
        Self::Backend(err)
    }
}
