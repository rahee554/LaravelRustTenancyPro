//! The explicit choice after a restore that was cut off: back to the data it had moved aside.

use super::super::{Job, PutBackReport, TenantBackups};
use super::swapping::Swapping;
use super::{Purpose, refused};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::BackupError;
use crate::ops::restore::{RestoreRequest, guard};
use crate::postgres::PgBackup;
use crate::postgres::backup::PgLock;

impl TenantBackups<'_> {
    pub(in crate::ops::tenant_backup) async fn put_back_postgres(
        &self,
        pg: &PgBackup,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
    ) -> Result<PutBackReport, BackupError> {
        let mut swapping = Swapping::new(pg, job)?;
        let mut lock = self.lock_database(pg, job).await?;
        swapping.hold(&*lock);
        let done = self
            .put_back_locked(admin, request, job, &mut swapping, &mut *lock)
            .await;
        lock.release().await;
        done?;
        Ok(PutBackReport {
            tenant: job.tenant.as_str().to_owned(),
            database: job.db.name.as_str().to_owned(),
            replaced: swapping.backup,
            live: request.live,
        })
    }

    async fn put_back_locked(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
        swapping: &mut Swapping<'_>,
        lock: &mut dyn PgLock,
    ) -> Result<(), BackupError> {
        let state = swapping.state().await?;
        if !state.interrupted {
            return Err(BackupError::NothingToPutBack(
                "no restore of this tenant was cut off; there is nothing to put back".to_owned(),
            ));
        }
        if state.objects == 0 {
            return swapping.move_back(swapping.swap.put_back()).await;
        }
        // What is in place now is dropped, so it needs a copy, always.
        let Some(backup) = request.backup else {
            return Err(refused(
                "the tenant's schema holds data that would be dropped; it is backed up first, always",
            ));
        };
        let saved = self
            .dump(swapping.pg, job, backup.unix_secs, Purpose::PutBack, lock)
            .await
            .map_err(|err| BackupError::PreRestoreBackupFailed(err.to_string()))?;
        swapping.backup = Some(saved.file);
        guard::check_target(admin, job.tenant, job.db, request.live).await?;
        swapping.move_back(swapping.swap.replace()).await
    }
}
