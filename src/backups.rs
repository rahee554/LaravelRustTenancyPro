//! Back up and restore a tenant from application code, for example a page of an admin console.
//!
//! [`backup`] and [`restore`] do what `tenant:backup` and `tenant:restore` do, with the same guards:
//! they take everything from the container and the environment, and work for every engine. Call them
//! from code that only an administrator can reach; neither checks who is asking.
//!
//! | What | Where it comes from |
//! |---|---|
//! | Tenants, databases, statuses, tools | the registered `TenancyBackend`, `TenantConnections`, `TenantAdmin`, `ProcessRunner` |
//! | Engine | a registered [`BackupEngine`], else the registered [`TenantEngine`](crate::middleware::TenantEngine) (`with_http` registers it); with neither, or two that disagree, nothing runs |
//! | Directory | `TENANCY_PRO_BACKUP_DIR`, else `backups/` in the tenant's folder ([`TenantFolders`], registered by the service provider) |
//! | Tools | `TENANCY_PRO_MYSQLDUMP`, `TENANCY_PRO_MYSQL`, `TENANCY_PRO_PG_DUMP`, `TENANCY_PRO_PG_RESTORE` |
//! | Time limit | `TENANCY_PRO_BACKUP_TIMEOUT`, seconds (30 minutes by default) |
//! | MySQL routines in backups | `TENANCY_PRO_BACKUP_ROUTINES` |

use crate::backend::TenancyBackend;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{
    BackupError, BackupLocation, BackupReport, BackupSettings, ProcessRunner, StopFlag,
    TenantConnections,
};
use crate::ops::delete::{DeletionSchedule, PurgeEntry, StopBeforeDrop};
use crate::ops::restore::{RestoreReport, RestoreRequest};
#[cfg(feature = "central-console")]
use crate::ops::tenant_backup::BackupEngine;
use crate::ops::tenant_backup::{BackupTenantBeforeDrop, TenantBackups};
use crate::tenant_folder::TenantFolders;

mod engine;
#[cfg(feature = "admin-console")]
pub(crate) mod list;
mod settings;
use engine::Engines;
pub(crate) use settings::routines;

/// What the container and the environment say about backups.
pub(crate) struct Setup {
    pub(crate) engine: Engines,
    pub(crate) location: BackupLocation,
    pub(crate) settings: BackupSettings,
}

impl Setup {
    /// For a backup: MySQL routines as `TENANCY_PRO_BACKUP_ROUTINES` says.
    pub(crate) async fn for_backup() -> laravel::Result<Self> {
        Self::new(routines()?).await
    }

    /// For a restore, which accepts stored code only with `allow_routines`.
    pub(crate) async fn for_restore(allow_routines: bool) -> laravel::Result<Self> {
        Self::new(allow_routines).await
    }

    async fn new(routines: bool) -> laravel::Result<Self> {
        Self::with(engine::registered().await?, routines).await
    }

    /// For a caller that knows the engine of its tenant.
    #[cfg(feature = "central-console")]
    pub(crate) async fn with_engine(engine: BackupEngine, routines: bool) -> laravel::Result<Self> {
        Self::with(Engines::only(engine), routines).await
    }

    async fn with(engine: Engines, routines: bool) -> laravel::Result<Self> {
        let mut settings = settings::tools()?;
        settings.routines = routines;
        Ok(Self {
            location: location().await?,
            engine,
            settings,
        })
    }
}

async fn location() -> laravel::Result<BackupLocation> {
    if let Some(dir) = settings::backup_dir() {
        return Ok(BackupLocation::Directory(dir.into()));
    }
    match laravel::resolve::<TenantFolders>().await {
        Ok(folders) => Ok(BackupLocation::TenantFolders((*folders).clone())),
        Err(_) => Err(laravel::Error::msg(
            "TENANCY_PRO_BACKUP_DIR is not set, and no tenant folders are registered \
             (TenancyServiceProvider registers them)",
        )),
    }
}

fn setup_error(err: laravel::Error) -> BackupError {
    BackupError::Refused(err.to_string())
}

/// Writes a backup of tenant `id` and returns its file: `tenant:backup <id>`, on any engine. Setting
/// `stop` ends it early; `StopFlag::default()` never does.
///
/// # Errors
///
/// [`BackupError`]; no partial file is left.
pub async fn backup(id: &str, stop: StopFlag) -> Result<BackupReport, BackupError> {
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(setup_error)?;
    let connections = laravel::resolve::<dyn TenantConnections>()
        .await
        .map_err(setup_error)?;
    let runner = laravel::resolve::<dyn ProcessRunner>()
        .await
        .map_err(setup_error)?;
    let setup = Setup::for_backup().await.map_err(setup_error)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| BackupError::Refused("the system clock is before 1970".to_owned()))?;
    let backups = TenantBackups {
        backend: &*backend,
        connections: &*connections,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop,
    };
    backups.backup(id, now.as_secs()).await
}

/// Puts the data of a backup in the place of the tenant's current data: `tenant:restore`, on any
/// engine. `request` carries the same guards as the command's flags: `confirm` must repeat the
/// tenant id (let the administrator type it), an active tenant needs `live`, and the current data is
/// backed up first unless `backup` is `None`. `allow_routines` accepts stored code in the backup.
///
/// # Errors
///
/// [`BackupError`]; its text says whether the earlier data is still in place.
pub async fn restore(
    request: &RestoreRequest<'_>,
    allow_routines: bool,
    stop: StopFlag,
) -> Result<RestoreReport, BackupError> {
    let admin = laravel::resolve::<dyn TenantAdmin>()
        .await
        .map_err(setup_error)?;
    restore_with(&*admin, request, allow_routines, stop).await
}

/// [`restore`] with this [`TenantAdmin`], for tenants whose admin is not in the container.
pub(crate) async fn restore_with(
    admin: &dyn TenantAdmin,
    request: &RestoreRequest<'_>,
    allow_routines: bool,
    stop: StopFlag,
) -> Result<RestoreReport, BackupError> {
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(setup_error)?;
    let connections = laravel::resolve::<dyn TenantConnections>()
        .await
        .map_err(setup_error)?;
    let runner = laravel::resolve::<dyn ProcessRunner>()
        .await
        .map_err(setup_error)?;
    let setup = Setup::for_restore(allow_routines)
        .await
        .map_err(setup_error)?;
    let backups = TenantBackups {
        backend: &*backend,
        connections: &*connections,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop,
    };
    backups.restore(admin, request).await
}

/// `tenant:purge-due --execute`: drops what is due at `now`, each tenant after a backup of it. A
/// tenant whose backup fails is not dropped. `stop` ends the run before the next drop.
pub(crate) async fn purge_due(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    now: u64,
    stop: StopFlag,
) -> laravel::Result<Vec<PurgeEntry>> {
    let backend = laravel::resolve::<dyn TenancyBackend>().await?;
    let connections = laravel::resolve::<dyn TenantConnections>().await?;
    let runner = laravel::resolve::<dyn ProcessRunner>().await?;
    let setup = Setup::for_backup().await?;
    let backups = TenantBackups {
        backend: &*backend,
        connections: &*connections,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop: stop.clone(),
    };
    let hook = StopBeforeDrop {
        inner: &BackupTenantBeforeDrop::new(backups, now),
        stop,
    };
    crate::ops::delete::purge_due(admin, schedule, &hook, now, true)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))
}
