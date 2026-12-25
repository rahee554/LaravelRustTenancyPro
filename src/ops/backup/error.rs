//! The error type shared by backup and restore.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::backend::BackendError;

mod display;

/// Why a backup or restore could not run. Messages never contain a credential.
#[derive(Debug)]
#[non_exhaustive]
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
    /// The caller asked the run to stop (Ctrl-C, SIGTERM); a tool that was running was killed.
    Cancelled,
    /// `tenant:restore` was cancelled when it was about to load the dump or was loading it.
    RestoreCancelled {
        /// The backup taken before the load; `None` with `--no-backup`.
        pre_restore_backup: Option<PathBuf>,
    },
    /// `tenant:restore` failed after the client was started: it was killed at its deadline, it
    /// reported an error, or it could not be watched to its end.
    RestoreFailed {
        /// The failure that ended the load.
        cause: Box<BackupError>,
        /// The backup taken before the load; `None` with `--no-backup`.
        pre_restore_backup: Option<PathBuf>,
    },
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
    /// Another backup or restore of this tenant is running.
    Busy(String),
    /// The connection that holds the PostgreSQL lock of a backup or restore was lost. Whatever was
    /// about to be changed was not.
    LockLost,
    /// The backup file is of another database engine than the tenant's.
    WrongEngine {
        /// The engine of the tenant databases.
        engine: &'static str,
        /// What the file is.
        file: String,
    },
    /// The backup belongs to another tenant, and `--force` was not given.
    OtherTenant {
        /// The tenant being restored.
        expected: String,
        /// The tenant the backup's manifest names (escaped).
        found: String,
    },
    /// The file is not a usable backup: damaged, cut short or not what its manifest describes.
    /// `--force` does not allow it.
    DamagedBackup(&'static str),
    /// Other connections kept the tenant's database locked, so nothing was written.
    DatabaseInUse,
    /// The database, its login or its server does not allow the operation. The text holds no
    /// credential.
    Refused(String),
    /// A restore that loads all or nothing failed: the tenant still has its earlier data.
    NotRestored {
        /// The failure that ended the restore.
        cause: Box<BackupError>,
        /// The backup taken before the load; `None` with `--no-backup`.
        pre_restore_backup: Option<PathBuf>,
    },
    /// No restore of this tenant was cut off, so nothing is waiting to be put back.
    NothingToPutBack(String),
    /// A backup of the database and the files ended after its first half.
    OnlyDatabase {
        /// What the second half failed with.
        cause: Box<BackupError>,
        /// The database backup. It is complete and stays.
        file: PathBuf,
    },
    /// A restore that has files in it failed.
    WithFiles {
        /// The failure that ended it. For a restore of both this is what the restore of the
        /// database says, also about the state the database is in.
        cause: Box<BackupError>,
        /// `None`: the tenant's earlier files are in place. Else why they could not be put back;
        /// they are whole, beside the new ones (`ScopedBackups::put_back`).
        undo: Option<String>,
    },
    /// A PostgreSQL restore failed or was cut off, and the earlier data could not be put back. It is
    /// whole, in another schema of the tenant's database (`TenantBackups::put_back`).
    KeptAside {
        /// The failure that ended the restore.
        cause: Box<BackupError>,
        /// Why the earlier data could not be put back.
        undo: String,
        /// The schema that holds it.
        schema: &'static str,
        /// The backup of that same data; `None` with `--no-backup`, and when an earlier run had moved
        /// the data aside. The schema is then the only copy.
        pre_restore_backup: Option<PathBuf>,
    },
    /// A PostgreSQL restore failed, and the schema with the earlier data is gone or belongs to another
    /// run: the backup removed it (only when the tenant's login owns its tables), or another restore
    /// took over after this one lost its lock. Nothing more was changed.
    EarlierDataGone {
        /// The failure that ended the restore.
        cause: Box<BackupError>,
        /// The backup taken before the load; `None` with `--no-backup`.
        pre_restore_backup: Option<PathBuf>,
    },
}

impl BackupError {
    /// The backup a failed restore had made of the earlier data. It stays, whatever failed.
    pub fn pre_restore_backup(&self) -> Option<&Path> {
        match self {
            Self::RestoreCancelled { pre_restore_backup }
            | Self::RestoreFailed {
                pre_restore_backup, ..
            }
            | Self::NotRestored {
                pre_restore_backup, ..
            }
            | Self::KeptAside {
                pre_restore_backup, ..
            }
            | Self::EarlierDataGone {
                pre_restore_backup, ..
            } => pre_restore_backup.as_deref(),
            Self::WithFiles { cause, .. } => cause.pre_restore_backup(),
            _ => None,
        }
    }
}

impl std::error::Error for BackupError {}

impl From<BackendError> for BackupError {
    fn from(err: BackendError) -> Self {
        Self::Backend(err)
    }
}
