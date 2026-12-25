//! The messages of [`BackupError`].

use std::fmt;
use std::path::Path;

use super::BackupError;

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
                write!(
                    f,
                    "the tool ran longer than {} seconds and was killed (raise \
                     TENANCY_PRO_BACKUP_TIMEOUT for a large database)",
                    limit.as_secs()
                )
            }
            Self::Cancelled => f.write_str("the run was cancelled"),
            Self::RestoreCancelled { pre_restore_backup } => {
                f.write_str("the run was cancelled; ")?;
                partly_restored(f, pre_restore_backup.as_deref())
            }
            Self::RestoreFailed {
                cause,
                pre_restore_backup,
            } => {
                write!(f, "{cause}; ")?;
                partly_restored(f, pre_restore_backup.as_deref())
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
            Self::Busy(id) => write!(
                f,
                "another backup or restore of tenant `{id}` is running; try again when it is done"
            ),
            Self::LockLost => f.write_str(
                "the connection that holds the tenant's backup lock was lost, so another backup or \
                 restore of the tenant may have started, or its application may be in use",
            ),
            Self::WrongEngine { engine, file } => write!(
                f,
                "the tenant databases are {engine}, but the backup file is {file}; restore refused"
            ),
            Self::OtherTenant { expected, found } => write!(
                f,
                "the backup is of tenant {found}, not of `{expected}`; use --force to override"
            ),
            Self::DamagedBackup(why) => write!(f, "the backup file is refused: {why}"),
            Self::DatabaseInUse => f.write_str(
                "other connections kept the tenant's database locked; nothing was written. Suspend \
                 the tenant, stop its workers and try again",
            ),
            Self::Refused(why) | Self::NothingToPutBack(why) => f.write_str(why),
            Self::OnlyDatabase { cause, file } => write!(
                f,
                "{cause}; the files are not backed up. The backup of the database is complete: {}",
                file.display()
            ),
            Self::WithFiles { cause, undo: None } => {
                write!(f, "{cause}. The tenant's earlier files are in place")
            }
            Self::WithFiles {
                cause,
                undo: Some(why),
            } => write!(
                f,
                "{cause}. The tenant's earlier files could not be put back ({why}). They are whole, \
                 in the folder `files.replaced` of the tenant's folder. Suspend the tenant and run \
                 `tenant:restore <id> --put-back --confirm=<id>`"
            ),
            Self::NotRestored {
                cause,
                pre_restore_backup,
            } => {
                write!(f, "{cause}; the tenant's earlier data is unchanged")?;
                also_in(f, pre_restore_backup.as_deref())
            }
            Self::KeptAside {
                cause,
                undo,
                schema,
                pre_restore_backup,
            } => {
                write!(
                    f,
                    "{cause}; the tenant's earlier data could not be put back ({undo}). Nothing of it \
                     is lost: it is in the schema `{schema}` of the tenant's database, or still in \
                     its place. Suspend the tenant and run `tenant:restore <id> --put-back \
                     --confirm=<id>`"
                )?;
                also_in(f, pre_restore_backup.as_deref())
            }
            Self::EarlierDataGone {
                cause,
                pre_restore_backup,
            } => {
                write!(
                    f,
                    "{cause}; the schema that held the tenant's earlier data is gone or belongs to \
                     another run, so nothing more was changed. Suspend the tenant and look at its \
                     tables before anything else. "
                )?;
                earlier_data(f, pre_restore_backup.as_deref())
            }
        }
    }
}

fn also_in(f: &mut fmt::Formatter<'_>, backup: Option<&Path>) -> fmt::Result {
    match backup {
        Some(file) => write!(f, " (it is also in {})", file.display()),
        None => Ok(()),
    }
}

/// What a load that did not finish leaves, and where the earlier data is.
fn partly_restored(f: &mut fmt::Formatter<'_>, backup: Option<&Path>) -> fmt::Result {
    f.write_str(
        "a load that did not finish can leave the tenant's database empty or partly restored. ",
    )?;
    earlier_data(f, backup)
}

fn earlier_data(f: &mut fmt::Formatter<'_>, backup: Option<&Path>) -> fmt::Result {
    match backup {
        Some(file) => write!(
            f,
            "Its earlier data is in the pre-restore backup {}",
            file.display()
        ),
        None => f.write_str("No pre-restore backup was taken"),
    }
}
