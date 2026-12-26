//! The backup of a kept database, which no tenant's record names any more.

use std::sync::Arc;

use super::error::{MoveError, MoveResult};
use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::backups::Setup;
use crate::maintenance::now_unix_seconds;
use crate::ops::backup::{BackupReport, OperationLock, ProcessRunner, StopFlag, TenantConnections};
use crate::ops::tenant_backup::TenantBackups;
use crate::tenant::{TenantDatabase, TenantId};

/// Says that the tenant's database is the kept one.
struct Kept {
    tenant: TenantId,
    database: TenantDatabase,
}

impl TenantConnections for Kept {
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        let known = tenant_id == self.tenant.as_str();
        Box::pin(async move { Ok(known.then(|| self.database.clone())) })
    }
}

/// Writes a backup beside the tenant's others, in the format of the kept database's engine.
pub(super) async fn back_up(
    tenant: &TenantId,
    database: TenantDatabase,
    stop: StopFlag,
) -> MoveResult<BackupReport> {
    let failed = |e: &dyn std::fmt::Display| {
        MoveError::failed(format!(
            "the kept database could not be backed up, so it is not removed: {e}"
        ))
    };
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(|e| failed(&e))?;
    let runner = laravel::resolve::<dyn ProcessRunner>()
        .await
        .map_err(|e| failed(&e))?;
    let setup = Setup::for_backup().await.map_err(|e| failed(&e))?;
    let dir = setup.location.dir_for(tenant).map_err(|e| failed(&e))?;
    let lock = Arc::new(OperationLock::acquire(&dir, tenant).map_err(|e| failed(&e))?);
    let kept = Kept {
        tenant: tenant.clone(),
        database: database.clone(),
    };
    TenantBackups {
        backend: &*backend,
        connections: &kept,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop,
    }
    .save_held(tenant, &database, &dir, &lock, now_unix_seconds())
    .await
    .map_err(|e| failed(&e))
}
