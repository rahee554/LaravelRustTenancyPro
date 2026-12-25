//! The step of a restore of both that runs inside the restore of the database.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use super::before_restore;
use crate::backend::BoxFuture;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::offload::offload;
use crate::ops::backup::{BackupError, plain_file_in};
use crate::ops::restore::guard;
use crate::ops::tenant_backup::scoped::ScopedBackups;
use crate::ops::tenant_backup::scoped::set::file_name;
use crate::ops::tenant_backup::{BeforeLoad, Job};

/// Runs inside the database restore, when that has checked everything and changed nothing yet.
pub(super) struct SwapFiles<'a> {
    pub(super) backups: &'a ScopedBackups<'a>,
    pub(super) admin: &'a dyn TenantAdmin,
    pub(super) job: Job<'a>,
    pub(super) live: bool,
    pub(super) unix_secs: Option<u64>,
    /// Whether the new files are in place.
    pub(super) swapped: Mutex<bool>,
}

impl SwapFiles<'_> {
    pub(super) fn swapped(&self) -> bool {
        *self.swapped.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn run(&self) -> Result<(), BackupError> {
        let (backups, job) = (self.backups, self.job);
        if let Some(unix_secs) = self.unix_secs {
            let engine = backups.database.engine.engine_for(job.db)?;
            let name = file_name(job.tenant, unix_secs, engine.extension());
            let database = plain_file_in(job.dir, &name)?;
            let saved = backups
                .save_files(job, unix_secs)
                .await
                .map_err(before_restore)?;
            let parts: (&Path, &Path) = (&database, &saved.file);
            let joined = backups.join(job, unix_secs, parts).await;
            joined.map_err(before_restore)?;
            // The status may have changed while the backup ran.
            guard::check_target(self.admin, job.tenant, job.db, self.live).await?;
        }
        let (held, folder) = (job.lock.clone(), backups.folder(job.tenant)?);
        let stop = Some(backups.database.stop.clone());
        let limit = backups.database.settings.timeout;
        offload(stop, limit, move |_| {
            let _held = held;
            folder.put_in_place()
        })
        .await?;
        *self.swapped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        Ok(())
    }
}

impl BeforeLoad for SwapFiles<'_> {
    fn before_load(&self) -> BoxFuture<'_, Result<(), BackupError>> {
        Box::pin(self.run())
    }
}
