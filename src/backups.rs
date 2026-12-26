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
//! | Most GiB of files in one backup | `TENANCY_PRO_BACKUP_FILES_MAX_GB` (100 by default) |
//!
//! [`backup_scope`] and [`restore_scope`] do the same with the tenant's files, alone or together with
//! the database ([`BackupScope`](crate::ops::backup::BackupScope)).

use laravel::container::Inject;

use crate::backend::TenancyBackend;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{
    BackupError, BackupLocation, BackupReport, BackupSettings, ProcessRunner, StopFlag,
    TenantConnections,
};
use crate::ops::delete::{DeleteError, DeletionSchedule, PurgeEntry, StopBeforeDrop};
use crate::ops::restore::{RestoreReport, RestoreRequest};
#[cfg(feature = "central-console")]
use crate::ops::tenant_backup::BackupEngine;
use crate::ops::tenant_backup::scoped::{FileLimits, ScopedBackups};
use crate::ops::tenant_backup::{BackupTenantBeforeDrop, LockTenantBeforeDrop, TenantBackups};
use crate::optional::optional;
use crate::tenant_folder::TenantFolders;

mod engine;
#[cfg(feature = "admin-console")]
pub(crate) mod list;
mod scope;
mod settings;
use engine::Engines;
#[cfg(feature = "admin-console")]
pub(crate) use scope::restore_scope_with;
pub use scope::{backup_scope, restore_scope};
pub(crate) use settings::routines;

/// What the container and the environment say about backups.
pub(crate) struct Setup {
    pub(crate) engine: Engines,
    pub(crate) location: BackupLocation,
    pub(crate) settings: BackupSettings,
    /// Where the tenants' files are, when that is known.
    pub(crate) folders: Option<TenantFolders>,
    pub(crate) files: FileLimits,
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
            folders: folders().await,
            files: settings::file_limits()?,
        })
    }

    /// `database` with the tenant's files.
    pub(crate) fn scoped<'a>(&self, database: TenantBackups<'a>) -> ScopedBackups<'a> {
        ScopedBackups {
            database,
            folders: self.folders.clone(),
            limits: self.files,
        }
    }
}

async fn folders() -> Option<TenantFolders> {
    let found = laravel::resolve::<TenantFolders>().await.ok()?;
    Some((*found).clone())
}

async fn location() -> laravel::Result<BackupLocation> {
    registered_location().await?.ok_or_else(|| {
        laravel::Error::msg(
            "TENANCY_PRO_BACKUP_DIR is not set, and no tenant folders are registered \
             (TenancyServiceProvider registers them)",
        )
    })
}

/// Where the backups are, or `None` when the application has no place for them.
async fn registered_location() -> laravel::Result<Option<BackupLocation>> {
    if let Some(dir) = settings::backup_dir() {
        return Ok(Some(BackupLocation::Directory(dir.into())));
    }
    let folders = optional::<TenantFolders>().await?;
    Ok(folders.map(|folders| BackupLocation::TenantFolders((*folders).clone())))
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
    backups.restore(&*admin, request).await
}

/// Whether the settings and registrations of a backup can be used. No backup is made.
#[cfg(feature = "admin-console")]
pub(crate) async fn usable() -> laravel::Result<()> {
    laravel::resolve::<dyn ProcessRunner>().await?;
    Setup::for_backup().await.map(drop)
}

/// `tenant:purge-due --execute`: drops what is due at `now`, each tenant after a backup of its
/// database and its files unless `backup` is false. A tenant whose backup fails, or that another
/// backup or restore works on, is not dropped. `stop` ends the run before the next drop.
pub(crate) async fn purge_due(
    admin: &dyn TenantAdmin,
    schedule: &dyn DeletionSchedule,
    backup: bool,
    now: u64,
    stop: StopFlag,
) -> laravel::Result<Vec<PurgeEntry>> {
    #[cfg(feature = "sqlite")]
    crate::sqlite::sweep::sweep().await;
    let failure = |error: DeleteError| laravel::Error::msg(error.to_string());
    if !backup {
        let location = registered_location().await?;
        let hook = StopBeforeDrop {
            inner: &LockTenantBeforeDrop::new(location.as_ref()),
            stop,
        };
        return crate::ops::delete::purge_due(admin, schedule, &hook, now, true)
            .await
            .map_err(failure);
    }
    let parts = Parts::resolve().await?;
    let hook = StopBeforeDrop {
        inner: &parts.backup_first(stop.clone(), now)?,
        stop,
    };
    crate::ops::delete::purge_due(admin, schedule, &hook, now, true)
        .await
        .map_err(failure)
}

/// `tenant:drop --now --no-backup`: drops tenant `id` while it holds the tenant's lock, or gives it
/// up when its creation did not finish and made no database.
pub(crate) async fn drop_without_backup(
    admin: &dyn TenantAdmin,
    id: &str,
    confirm: Option<&str>,
) -> laravel::Result<Option<String>> {
    let location = registered_location().await?;
    let hook = LockTenantBeforeDrop::new(location.as_ref());
    let schedule = optional::<dyn DeletionSchedule>().await?;
    crate::ops::delete::drop_or_give_up(admin, schedule.as_deref(), &hook, id, confirm)
        .await
        .map(|(_, note)| note)
        .map_err(|error| match error {
            // The text of the error is about a backup, and there was none.
            DeleteError::NotDropped { id, cause } => {
                laravel::Error::msg(format!("tenant `{id}` was not dropped: {cause}"))
            }
            other => laravel::Error::msg(other.to_string()),
        })
}

/// `tenant:drop --now`: backs up the database and the files of tenant `id` and drops it, and holds the tenant's lock from before
/// the backup until the drop has returned. Returns the backup's note.
pub(crate) async fn drop_now(
    admin: &dyn TenantAdmin,
    id: &str,
    confirm: Option<&str>,
    now: u64,
    stop: StopFlag,
) -> laravel::Result<Option<String>> {
    // A refusal needs no backup settings.
    crate::ops::admin::droppable(admin, id, confirm)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let parts = Parts::resolve().await?;
    let hook = StopBeforeDrop {
        inner: &parts.backup_first(stop.clone(), now)?,
        stop,
    };
    crate::ops::delete::drop_now(admin, &hook, id, confirm)
        .await
        .map(|(_, note)| note)
        .map_err(|error| laravel::Error::msg(error.to_string()))
}

/// What the backup before a drop is made with.
struct Parts {
    backend: Inject<dyn TenancyBackend>,
    connections: Inject<dyn TenantConnections>,
    runner: Inject<dyn ProcessRunner>,
    setup: Setup,
}

impl Parts {
    async fn resolve() -> laravel::Result<Self> {
        Ok(Self {
            backend: laravel::resolve::<dyn TenancyBackend>().await?,
            connections: laravel::resolve::<dyn TenantConnections>().await?,
            runner: laravel::resolve::<dyn ProcessRunner>().await?,
            setup: Setup::for_backup().await?,
        })
    }

    /// The backup of the database and the files that comes before a drop.
    fn backup_first(
        &self,
        stop: StopFlag,
        now: u64,
    ) -> laravel::Result<BackupTenantBeforeDrop<'_>> {
        let folders = self.setup.folders.clone().ok_or_else(|| {
            laravel::Error::msg(
                "nothing was dropped: it is not known where the tenants' files are, so they cannot \
                 be backed up first (TenancyServiceProvider registers the tenant folders)",
            )
        })?;
        let hook = BackupTenantBeforeDrop::new(self.backups(stop), now);
        Ok(hook.with_files(folders, self.setup.files))
    }

    fn backups(&self, stop: StopFlag) -> TenantBackups<'_> {
        TenantBackups {
            backend: &*self.backend,
            connections: &*self.connections,
            runner: &*self.runner,
            engine: &self.setup.engine,
            location: &self.setup.location,
            settings: &self.setup.settings,
            stop,
        }
    }
}
