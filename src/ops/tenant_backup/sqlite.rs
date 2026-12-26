//! SQLite: the backup is a copy of the tenant's file made by SQLite itself, and a restore copies a
//! checked one back over the live file in one transaction (see `crate::sqlite::copy`).
//!
//! The live path comes only from the crate's [`SqliteDirectory`], and is looked up again right
//! before it is written.
//!
//! A restore never works on the file in the backup directory: that is first copied to
//! `<database>.sqlite.restoring` beside the live file, and the bytes copied are the bytes compared
//! with the manifest, checked by SQLite and loaded. When the tenant has no file any more, the copy
//! becomes its file.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{Job, TenantBackups};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::files::{Draft, Opened};
use crate::ops::backup::offload::{Cancel, offload};
use crate::ops::backup::partial::Partial;
use crate::ops::backup::process::claim_file;
use crate::ops::backup::{BackupError, BackupReport};
use crate::ops::restore::{RestoreReport, RestoreRequest, guard};
use crate::sqlite::{SqliteDirectory, SqliteError, TenantFile, copy, mark};
use crate::tenant::TenantId;

const ENGINE: &str = "sqlite";

fn refused(err: SqliteError) -> BackupError {
    BackupError::Refused(err.to_string())
}

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(e.kind().to_string())
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The files SQLite keeps beside a database.
const SIDE_FILES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Whether something is at `path`. An answer the system does not give counts as yes.
fn taken(path: &Path) -> bool {
    !matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// The checked copy of a backup beside the live file. Dropping it removes the copy.
struct Staged {
    path: PathBuf,
    guard: Partial,
}

/// Copies the opened backup beside the live file and checks the copy. Triggers run later with
/// whatever the application may do, so they are accepted only with `routines`.
fn stage(
    opened: &mut Opened,
    live: &Path,
    (tenant, force, routines): (&TenantId, bool, bool),
    cancel: &Cancel,
) -> Result<Staged, BackupError> {
    let path = beside(live, copy::RESTORING);
    // The caller holds the tenant's lock, so a copy that is there is what a crash left.
    for leftover in ["", "-wal", "-shm", "-journal"] {
        match std::fs::remove_file(beside(&path, leftover)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io_error(e)),
            _ => {}
        }
    }
    let mut copy_file = claim_file(&path)?;
    let guard = Partial::new(path.clone());
    let mut start = Vec::with_capacity(copy::MAGIC.len());
    opened.check_contents(|block| {
        cancel.check()?;
        let missing = copy::MAGIC.len() - start.len();
        start.extend_from_slice(&block[..block.len().min(missing)]);
        copy_file.write_all(block).map_err(io_error)
    })?;
    opened.check_unchanged()?;
    if start != copy::MAGIC {
        return Err(BackupError::DamagedBackup("it is not a SQLite database"));
    }
    copy_file.sync_all().map_err(io_error)?;
    drop(copy_file);
    copy::check(&path)?;
    if !routines && copy::triggers(&path)? > 0 {
        return Err(BackupError::Refused(
            "the backup holds triggers; they are accepted only with --allow-routines".to_owned(),
        ));
    }
    // In the copy, so that the data and whose it is are replaced in one transaction.
    mark::stamp(&path, tenant, force)?;
    Ok(Staged { path, guard })
}

/// Puts the staged copy in the place of the live data.
fn put_in_place(staged: Staged, live: &Path, cancel: &Cancel) -> Result<(), BackupError> {
    if taken(live) {
        return copy::load(&staged.path, live, cancel);
    }
    // SQLite would replay a leftover log of the lost file into the new one.
    if SIDE_FILES.iter().any(|side| taken(&beside(live, side))) {
        return Err(BackupError::Refused(
            "the tenant has no database file, but a -wal, -shm or -journal file of it is still \
             there; move that away first"
                .to_owned(),
        ));
    }
    staged.guard.publish(live).map(drop)
}

/// The file that a drop which was cut off left aside.
pub(super) async fn put_back(files: &SqliteDirectory, job: Job<'_>) -> Result<(), BackupError> {
    #[cfg(feature = "laravel")]
    crate::sqlite::dropping::recover(files, job.tenant, &job.db.name)
        .await
        .map_err(|error| BackupError::Refused(error.to_string()))?;
    // Only the framework's admin drops tenants, so nothing is aside without it.
    #[cfg(not(feature = "laravel"))]
    let _ = (files, job);
    Ok(())
}

impl TenantBackups<'_> {
    pub(super) async fn save_sqlite(
        &self,
        files: &Arc<SqliteDirectory>,
        job: Job<'_>,
        unix_secs: u64,
    ) -> Result<BackupReport, BackupError> {
        let live = TenantFile::for_tenant(files, job.tenant, &job.db.name).map_err(refused)?;
        if !taken(live.path()) {
            return Err(BackupError::Refused(
                "the tenant has no SQLite file to back up".to_owned(),
            ));
        }
        let (held, dir) = (job.lock.clone(), job.dir.to_path_buf());
        let (owner, database) = (job.tenant.clone(), job.db.clone());
        let work = move |cancel: &Cancel| {
            let _held = held; // until this thread is done, also when nobody waits for it any more
            let draft = Draft::begin(&dir, &owner, unix_secs, ENGINE)?;
            let saved = copy::save(live.path(), draft.path(), cancel)
                .and_then(|()| copy::triggers(draft.path()));
            let triggers = match saved {
                Ok(triggers) => triggers,
                Err(err) => return Err(draft.fail(err)),
            };
            let (file, mut warning) = draft.publish(ENGINE, &owner, &database, None)?;
            if triggers > 0 {
                let more = "the backup holds triggers; restoring it needs --allow-routines";
                warning = Some(warning.map_or_else(|| more.to_owned(), |w| format!("{w}; {more}")));
            }
            Ok((file, warning))
        };
        let (file, warning) = offload(Some(self.stop.clone()), self.settings.timeout, work).await?;
        Ok(BackupReport {
            tenant: job.tenant.as_str().to_owned(),
            database: job.db.name.as_str().to_owned(),
            file,
            warning,
        })
    }

    pub(super) async fn restore_sqlite(
        &self,
        files: &Arc<SqliteDirectory>,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
    ) -> Result<RestoreReport, BackupError> {
        let (tenant, db) = (job.tenant, job.db);
        files.create_folder(tenant).map_err(refused)?;
        let live = TenantFile::for_tenant(files, tenant, &db.name).map_err(refused)?;
        let mut opened = Opened::open(job.dir, request.file)?;
        opened.check_owner(ENGINE, tenant, db, request.force)?;
        let real = opened.real.clone();
        let (stop, limit) = (&self.stop, self.settings.timeout);
        let (held, routines) = (job.lock.clone(), self.settings.routines);
        let (owner, force) = (tenant.clone(), request.force);
        let staged = offload(Some(stop.clone()), limit, move |cancel: &Cancel| {
            let _held = held;
            stage(&mut opened, live.path(), (&owner, force, routines), cancel)
        })
        .await?;
        // The backup is accepted; only now is the safety copy worth taking.
        let pre_restore_backup = match request.backup {
            Some(backup) => Some(
                self.save_sqlite(files, job, backup.unix_secs)
                    .await
                    .map_err(|err| BackupError::PreRestoreBackupFailed(err.to_string()))?
                    .file,
            ),
            None => None,
        };
        // The status may have changed while the backup ran, and the file may have been swapped.
        guard::check_target(admin, tenant, db, request.live).await?;
        let live = TenantFile::for_tenant(files, tenant, &db.name).map_err(refused)?;
        if let Err(cause) = job.before_load().await {
            return Err(BackupError::NotRestored {
                cause: Box::new(cause),
                pre_restore_backup,
            });
        }
        let held = job.lock.clone();
        let loaded = offload(Some(stop.clone()), limit, move |cancel: &Cancel| {
            let _held = held;
            put_in_place(staged, live.path(), cancel)
        })
        .await;
        if let Err(cause) = loaded {
            return Err(BackupError::NotRestored {
                cause: Box::new(cause),
                pre_restore_backup,
            });
        }
        Ok(RestoreReport {
            tenant: tenant.as_str().to_owned(),
            database: db.name.as_str().to_owned(),
            file: real,
            forced: request.force,
            routines,
            pre_restore_backup,
            live: request.live,
        })
    }
}
