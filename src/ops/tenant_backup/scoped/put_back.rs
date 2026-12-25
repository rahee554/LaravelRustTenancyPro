//! The explicit choice after a restore that was cut off: back to what it had moved aside.

use std::sync::Arc;

use super::{ScopedBackups, ScopedPutBackReport};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::offload::offload;
use crate::ops::backup::{BackupError, OperationLock, tenant_database};
use crate::ops::restore::{RestoreRequest, guard};
use crate::ops::tenant_backup::Job;

impl ScopedBackups<'_> {
    /// `tenant:restore <id> --put-back`: goes back to the files, and with PostgreSQL to the database,
    /// that a restore which was cut off had moved aside. What is in place now is backed up first.
    /// The guards are those of a restore; `file` and `force` of the request are not used.
    ///
    /// # Errors
    ///
    /// [`BackupError`]; [`BackupError::NothingToPutBack`] when no restore was cut off.
    pub async fn put_back(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
    ) -> Result<ScopedPutBackReport, BackupError> {
        guard::check_request(request)?;
        let parent = &self.database;
        let (tenant, db) = tenant_database(parent.backend, parent.connections, request.id).await?;
        guard::check_target(admin, &tenant, &db, request.live).await?;
        // Without folders there are no files that could have been cut off.
        let folder = self.folder(&tenant).ok();
        let waiting = match &folder {
            Some(folder) => folder.heal()?,
            None => false,
        };
        let database = match parent.put_back(admin, request).await {
            Ok(report) => Some(report),
            Err(BackupError::NothingToPutBack(_)) if waiting => None,
            Err(err) => return Err(err),
        };
        let replaced_files = match folder.filter(|_| waiting) {
            None => None,
            Some(folder) => {
                let dir = parent.location.dir_for(&tenant)?;
                let lock = Arc::new(OperationLock::acquire(&dir, &tenant)?);
                // Another run may have done it before this one had the lock.
                if !folder.heal()? {
                    return Err(BackupError::NothingToPutBack(
                        "the earlier files are back already".to_owned(),
                    ));
                }
                let job = Job {
                    tenant: &tenant,
                    db: &db,
                    dir: &dir,
                    lock: &lock,
                    before_load: None,
                };
                let Some(backup) = request.backup else {
                    return Err(BackupError::Refused(
                        "the files in place now would be removed; they are backed up first, always"
                            .to_owned(),
                    ));
                };
                let saved = self.save_files(job, backup.unix_secs).await;
                let saved =
                    saved.map_err(|err| BackupError::PreRestoreBackupFailed(err.to_string()))?;
                guard::check_target(admin, &tenant, &db, request.live).await?;
                let (held, stop) = (lock.clone(), Some(parent.stop.clone()));
                offload(stop, parent.settings.timeout, move |_| {
                    let _held = held;
                    folder.undo()
                })
                .await?;
                Some(saved.file)
            }
        };
        Ok(ScopedPutBackReport {
            tenant: tenant.as_str().to_owned(),
            database,
            replaced_files,
            live: request.live,
        })
    }
}
