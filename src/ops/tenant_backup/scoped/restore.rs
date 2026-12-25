//! The order of the steps of a restore that has files in it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::set::{BackupSet, file_name};
use super::unpack::{Checked, check, unpack};
use super::{ENGINE, FileCount, ScopedBackups, ScopedRestoreReport, cut_off};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::files::Opened;
use crate::ops::backup::offload::{Cancel, offload};
use crate::ops::backup::scope::{BackupScope, SET_EXTENSION};
use crate::ops::backup::{BackupError, OperationLock, tenant_database};
use crate::ops::restore::{RestoreRequest, guard};
use crate::ops::tenant_backup::Job;

mod hook;
use hook::SwapFiles;

fn before_restore(err: BackupError) -> BackupError {
    BackupError::PreRestoreBackupFailed(err.to_string())
}

impl ScopedBackups<'_> {
    /// `tenant:restore <id> <file>`: puts what the backup holds in the place of the tenant's present
    /// state, after the guards of [`TenantBackups::restore`](super::super::TenantBackups::restore).
    /// The end of the file name says what it holds ([`BackupScope::of_file`]).
    ///
    /// # Errors
    ///
    /// [`BackupError`]. For files, [`BackupError::NotRestored`]: the earlier files are in place. For
    /// both, [`BackupError::WithFiles`] says what the database restore failed with and where the
    /// earlier files are.
    pub async fn restore(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
    ) -> Result<ScopedRestoreReport, BackupError> {
        let scope = BackupScope::of_file(request.file);
        if scope == BackupScope::Database {
            let report = self.database.restore(admin, request).await?;
            return Ok(ScopedRestoreReport {
                tenant: report.tenant.clone(),
                scope,
                file: report.file.clone(),
                pre_restore_backup: report.pre_restore_backup.clone(),
                live: report.live,
                database: Some(report),
                files: None,
                warnings: Vec::new(),
            });
        }
        // Confirmation and flags before any file or database access.
        let tenant = guard::check_request(request)?;
        let parent = &self.database;
        let (tenant, db) =
            tenant_database(parent.backend, parent.connections, tenant.as_str()).await?;
        guard::check_target(admin, &tenant, &db, request.live).await?;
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
        if folder.heal()? {
            return Err(cut_off(&tenant));
        }
        if let Some(backup) = request.backup {
            // Said before the work, not after it.
            self.check_free(job, scope, backup.unix_secs)?;
        }
        if scope == BackupScope::Files {
            self.restore_files(admin, request, job).await
        } else {
            self.restore_both(admin, request, job).await
        }
    }

    /// Checks the archive `name` completely, then unpacks it beside the files. With `set`, the two
    /// parts of the set are compared with it first.
    async fn stage(
        &self,
        job: Job<'_>,
        name: &str,
        force: bool,
        set: Option<BackupSet>,
    ) -> Result<(PathBuf, Checked), BackupError> {
        let folder = self.folder(job.tenant)?;
        let mut opened = Opened::open(job.dir, name)?;
        opened.check_owner(ENGINE, job.tenant, job.db, force)?;
        let real = opened.real.clone();
        let (held, dir, limits) = (job.lock.clone(), job.dir.to_path_buf(), self.limits);
        let work = move |cancel: &Cancel| {
            let _held = held; // until this thread is done, also when nobody waits for it any more
            if let Some(set) = set {
                set.check_parts(&dir, opened.manifest.as_ref(), cancel)?;
            }
            let checked = check(&mut opened, limits, cancel)?;
            super::gather::check_plain(folder.path(), &folder.live())?;
            std::fs::create_dir_all(folder.path())
                .map_err(|e| BackupError::Io(format!("tenant folder: {}", e.kind())))?;
            folder.clear()?;
            unpack(&mut opened, &checked, &folder.staged(), limits, cancel)?;
            Ok((real, checked))
        };
        let stop = Some(self.database.stop.clone());
        offload(stop, self.database.settings.timeout, work).await
    }

    /// Ends a restore whose new folder is not in place: makes sure that the old one is, and removes the
    /// unpacked one. Returns why the old one is not in place.
    async fn unstage(&self, job: Job<'_>) -> Option<String> {
        let folder = match self.folder(job.tenant) {
            Ok(folder) => folder,
            Err(err) => return Some(err.to_string()),
        };
        let held = job.lock.clone();
        let done = offload(None, std::time::Duration::MAX, move |_| {
            let _held = held;
            if folder.heal()? {
                return Err(BackupError::Io("both folders are there".to_owned()));
            }
            let _ = folder.clear(); // else the next restore does it
            Ok(())
        });
        done.await.err().map(|err| err.to_string())
    }

    async fn restore_files(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
    ) -> Result<ScopedRestoreReport, BackupError> {
        let (file, checked) = self.stage(job, request.file, request.force, None).await?;
        let ready = async {
            let saved = match request.backup {
                Some(backup) => Some(
                    self.save_files(job, backup.unix_secs)
                        .await
                        .map_err(before_restore)?
                        .file,
                ),
                None => None,
            };
            // The status may have changed while the backup ran.
            guard::check_target(admin, job.tenant, job.db, request.live).await?;
            Ok(saved)
        };
        let pre_restore_backup = match ready.await {
            Ok(saved) => saved,
            Err(err) => {
                self.unstage(job).await;
                return Err(err);
            }
        };
        let (held, folder) = (job.lock.clone(), self.folder(job.tenant)?);
        let stop = Some(self.database.stop.clone());
        let limit = self.database.settings.timeout;
        let done = offload(stop, limit, move |_| {
            let _held = held;
            folder.put_in_place()?;
            folder.commit().inspect_err(|_| {
                let _ = folder.undo(); // `unstage` looks at what it left
            })
        })
        .await;
        let warning = match done {
            Ok(warning) => warning,
            Err(err) => {
                let cause = Box::new(err);
                return Err(match self.unstage(job).await {
                    None => BackupError::NotRestored {
                        cause,
                        pre_restore_backup,
                    },
                    undo => BackupError::WithFiles { cause, undo },
                });
            }
        };
        Ok(ScopedRestoreReport {
            tenant: job.tenant.as_str().to_owned(),
            scope: BackupScope::Files,
            file,
            database: None,
            files: Some(count(&checked)),
            pre_restore_backup,
            live: request.live,
            warnings: warning.into_iter().collect(),
        })
    }

    async fn restore_both(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
    ) -> Result<ScopedRestoreReport, BackupError> {
        let (set, file) = BackupSet::open(job.dir, request.file)?;
        set.check_owner(job.tenant, job.db, request.force)?;
        let engine = self.database.engine.engine_for(job.db)?;
        engine.check_file(&set.database.file)?;
        let (database_file, archive) = (set.database.file.clone(), set.files.file.clone());
        let staged = self.stage(job, &archive, request.force, Some(set)).await;
        let (_, checked) = staged?;
        // The database restore checks its own file and backs the database up. Right before it loads,
        // it asks `hook`, which backs the files up and puts the new ones in place.
        let hook = SwapFiles {
            backups: self,
            admin,
            job,
            live: request.live,
            unix_secs: request.backup.map(|backup| backup.unix_secs),
            swapped: Mutex::new(false),
        };
        let part = RestoreRequest {
            file: &database_file,
            ..request.clone()
        };
        let with_hook = Job {
            before_load: Some(&hook),
            ..job
        };
        let restored = self
            .database
            .restore_held(&engine, admin, &part, with_hook)
            .await;
        let (held, folder) = (job.lock.clone(), self.folder(job.tenant)?);
        let limit = std::time::Duration::MAX;
        let report = match restored {
            Ok(report) => report,
            Err(cause) => {
                let undo = if hook.swapped() {
                    let undone = offload(None, limit, move |_| {
                        let _held = held;
                        folder.undo()
                    });
                    undone.await.err().map(|err| err.to_string())
                } else {
                    self.unstage(job).await
                };
                return Err(BackupError::WithFiles {
                    cause: Box::new(cause),
                    undo,
                });
            }
        };
        // Both are in place. What is left is to let go of the old folder, so a failure is a warning.
        let committed = offload(None, limit, move |_| {
            let _held = held;
            folder.commit()
        });
        let warning = committed.await.unwrap_or_else(|err| {
            Some(format!(
                "the restore is complete, but the earlier files still have their place kept ({err}). \
                 Delete the folder `files.replaced` in the tenant's folder: until then its files \
                 are neither backed up nor restored"
            ))
        });
        self.database.mark_again(job.tenant).await?;
        let set_file = request.backup.map(|b| {
            job.dir
                .join(file_name(job.tenant, b.unix_secs, SET_EXTENSION))
        });
        Ok(ScopedRestoreReport {
            tenant: job.tenant.as_str().to_owned(),
            scope: BackupScope::Both,
            file,
            database: Some(report),
            files: Some(count(&checked)),
            pre_restore_backup: set_file,
            live: request.live,
            warnings: warning.into_iter().collect(),
        })
    }
}

fn count(checked: &Checked) -> FileCount {
    FileCount {
        files: checked.files,
        bytes: checked.bytes,
    }
}
