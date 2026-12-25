//! Backup and restore of a tenant's database, its files, or both ([`BackupScope`]).
//!
//! | Scope | Files in the directory of backups |
//! |---|---|
//! | `database` | `<id>-<time>.sql`, `.sqlite` or `.dump`, as [`TenantBackups`] writes it |
//! | `files` | `<id>-<time>.files.tar` and its `.manifest` |
//! | `both` | the files of both, and `<id>-<time>.both`, which names them with their checksums |
//!
//! "Files" is the folder `files/` of the tenant's folder ([`TenantFolders::files`]), the root of its
//! local disk. The database, the backups, lock files and temporary files are beside it, not in it. A
//! tenant whose disk is on S3 has nothing there, and its bucket is in no backup.
//!
//! The end of the name of the file given to a restore says what is replaced, and nothing else is
//! touched. Everything is checked and unpacked before anything changes; then the present state of the
//! same scope is backed up; then the folders change places (`swap`), and with `both` the database is
//! loaded while the old folder is still there. When that fails, the old folder goes back.

use std::path::Path;
use std::sync::Arc;

use super::{Job, TenantBackups};
use crate::ops::backup::files::Draft;
use crate::ops::backup::offload::{Cancel, offload};
use crate::ops::backup::scope::{BackupScope, FILES_EXTENSION, SET_EXTENSION};
use crate::ops::backup::{BackupError, OperationLock, plain_file_in, tenant_database};
use crate::tenant::TenantId;
use crate::tenant_folder::TenantFolders;

mod gather;
mod names;
mod put_back;
mod remove;
mod report;
mod restore;
pub(crate) mod set;
mod swap;
mod tar;
#[cfg(test)]
mod tests;
mod unpack;

pub use names::FileLimits;
pub use report::{FileCount, ScopedBackupReport, ScopedPutBackReport, ScopedRestoreReport};
use swap::Folder;
pub(crate) use swap::heal_all;

/// Said with every backup that has files: which disk a tenant uses is not known here.
pub(crate) const ONLY_LOCAL: &str = "files on S3 or another remote disk are in no backup";

/// The word for the engine in the manifest of an archive of files.
const ENGINE: &str = "files";

/// [`TenantBackups`] with the tenant's files.
#[derive(Clone)]
pub struct ScopedBackups<'a> {
    /// Everything a backup or restore of the database needs, and where backups go.
    pub database: TenantBackups<'a>,
    /// Where the tenants' files are. `None`: not known, so every scope with files is refused.
    pub folders: Option<TenantFolders>,
    /// How much an archive may hold.
    pub limits: FileLimits,
}

/// An archive that was written.
struct SavedFiles {
    file: std::path::PathBuf,
    count: FileCount,
    warnings: Vec<String>,
}

fn cut_off(tenant: &TenantId) -> BackupError {
    BackupError::Refused(format!(
        "a restore of this tenant's files was cut off: its earlier files are in the folder \
         `files.replaced` beside `files`. Put them back first: `tenant:restore {tenant} --put-back \
         --confirm={tenant}`"
    ))
}

impl ScopedBackups<'_> {
    fn folder(&self, tenant: &TenantId) -> Result<Folder<'static>, BackupError> {
        let folders = self.folders.as_ref().ok_or_else(|| {
            BackupError::Refused(
                "it is not known where the tenants' files are: no tenant folders are registered \
                 (TenancyServiceProvider registers them)"
                    .to_owned(),
            )
        })?;
        Ok(Folder::of(folders, tenant))
    }

    /// `tenant:backup <id> --scope=<scope>`: writes a backup of the tenant's present state.
    /// `unix_secs` is the time in the file names; an existing file is never replaced.
    ///
    /// # Errors
    ///
    /// [`BackupError`]; no partial file is left. With [`BackupScope::Both`],
    /// [`BackupError::OnlyDatabase`] says that the database backup was finished and stays.
    pub async fn backup(
        &self,
        id: &str,
        scope: BackupScope,
        unix_secs: u64,
    ) -> Result<ScopedBackupReport, BackupError> {
        if scope == BackupScope::Database {
            let report = self.database.backup(id, unix_secs).await?;
            return Ok(ScopedBackupReport::of_database(report));
        }
        let made = self.backup_and_hold(id, scope, unix_secs, false).await;
        made.map(|(report, _)| report)
    }

    /// A backup with files, and the tenant's lock, still held.
    pub(super) async fn backup_and_hold(
        &self,
        id: &str,
        scope: BackupScope,
        unix_secs: u64,
        before_drop: bool,
    ) -> Result<(ScopedBackupReport, Arc<OperationLock>), BackupError> {
        let parent = &self.database;
        let (tenant, db) = tenant_database(parent.backend, parent.connections, id).await?;
        let folder = self.folder(&tenant)?;
        let dir = parent.location.dir_for(&tenant)?;
        let lock = Arc::new(OperationLock::acquire(&dir, &tenant)?);
        let job = Job {
            tenant: &tenant,
            db: &db,
            dir: &dir,
            lock: &lock,
            before_load: None,
        };
        // Otherwise a missing or half-decided folder would be saved as the tenant's files.
        if folder.heal()? {
            return Err(cut_off(&tenant));
        }
        self.check_free(job, scope, unix_secs)?;
        let mut database = None;
        if scope.has_database() {
            // First: the rows then name no file that was made after the archive.
            let engine = parent.engine.engine_for(&db)?;
            database = Some(parent.save(&engine, job, unix_secs, before_drop).await?);
        }
        let only = |cause| match &database {
            None => cause,
            Some(report) => BackupError::OnlyDatabase {
                cause: Box::new(cause),
                file: report.file.clone(),
            },
        };
        let saved = self.save_files(job, unix_secs).await.map_err(only)?;
        let file = match &database {
            None => saved.file.clone(),
            Some(report) => {
                let parts = (report.file.as_path(), saved.file.as_path());
                self.join(job, unix_secs, parts).await.map_err(only)?
            }
        };
        let mut warnings = saved.warnings;
        let database_file = database.map(|report| {
            warnings.splice(0..0, report.warning);
            report.file
        });
        let report = ScopedBackupReport {
            tenant: tenant.as_str().to_owned(),
            database: db.name.as_str().to_owned(),
            scope,
            file,
            database_file,
            files_file: Some(saved.file),
            files: Some(saved.count),
            warnings,
        };
        Ok((report, lock))
    }

    /// Refuses names that are taken before the work starts.
    fn check_free(
        &self,
        job: Job<'_>,
        scope: BackupScope,
        unix_secs: u64,
    ) -> Result<(), BackupError> {
        let both = (scope == BackupScope::Both).then_some(SET_EXTENSION);
        for extension in [FILES_EXTENSION].into_iter().chain(both) {
            let name = set::file_name(job.tenant, unix_secs, extension);
            if plain_file_in(job.dir, &name)?.symlink_metadata().is_ok() {
                return Err(BackupError::AlreadyExists);
            }
        }
        Ok(())
    }

    /// Writes the archive of what is in `files` now. The caller holds the lock and has looked for a
    /// restore that was cut off.
    async fn save_files(&self, job: Job<'_>, unix_secs: u64) -> Result<SavedFiles, BackupError> {
        let folder = self.folder(job.tenant)?;
        let (held, dir) = (job.lock.clone(), job.dir.to_path_buf());
        let (owner, database) = (job.tenant.clone(), job.db.clone());
        let limits = self.limits;
        let work = move |cancel: &Cancel| {
            let _held = held; // until this thread is done, also when nobody waits for it any more
            check_apart(&dir, &folder.live())?;
            let mut draft = Draft::begin(&dir, &owner, unix_secs, FILES_EXTENSION)?;
            let (path, live) = (folder.path(), folder.live());
            let found = match gather::gather(path, &live, draft.file(), limits, cancel) {
                Ok(found) => found,
                Err(err) => return Err(draft.fail(err)),
            };
            let (file, warning) = draft.publish(ENGINE, &owner, &database, None)?;
            let mut warnings: Vec<String> = warning.into_iter().collect();
            if found.skipped > 0 {
                warnings.push(format!(
                    "{} links or special files among the tenant's files are not in the backup",
                    found.skipped
                ));
            }
            if found.moved {
                warnings.push(
                    "files changed while they were read, so the archive is not of one moment. \
                     Suspend the tenant, or turn its maintenance on, for one that is"
                        .to_owned(),
                );
            }
            Ok(SavedFiles {
                file,
                count: FileCount {
                    files: found.files,
                    bytes: found.bytes,
                },
                warnings,
            })
        };
        let stop = Some(self.database.stop.clone());
        offload(stop, self.database.settings.timeout, work).await
    }

    /// Writes the set that names the two finished backups.
    async fn join(
        &self,
        job: Job<'_>,
        unix_secs: u64,
        (database, archive): (&Path, &Path),
    ) -> Result<std::path::PathBuf, BackupError> {
        let (held, dir) = (job.lock.clone(), job.dir.to_path_buf());
        let (tenant, db) = (job.tenant.clone(), job.db.clone());
        let (database, archive) = (database.to_path_buf(), archive.to_path_buf());
        let stop = Some(self.database.stop.clone());
        offload(stop, self.database.settings.timeout, move |cancel| {
            let _held = held;
            set::write(
                &dir,
                (&tenant, &db),
                unix_secs,
                (&database, &archive),
                cancel,
            )
        })
        .await
    }
}

/// Refuses a directory of backups inside the files it would hold.
fn check_apart(dir: &Path, files: &Path) -> Result<(), BackupError> {
    let real = |path: &Path| path.canonicalize().ok();
    match (real(dir), real(files)) {
        (Some(dir), Some(files)) if dir.starts_with(&files) => Err(BackupError::UnsafePath(
            "the backup directory is inside the tenant's files",
        )),
        _ => Ok(()),
    }
}
