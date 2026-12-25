//! [`backup`](super::backup) and [`restore`](super::restore) with a choice of what is in the backup.

use super::{Setup, setup_error};
use crate::backend::TenancyBackend;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{BackupError, BackupScope, ProcessRunner, StopFlag, TenantConnections};
use crate::ops::restore::RestoreRequest;
use crate::ops::tenant_backup::TenantBackups;
use crate::ops::tenant_backup::scoped::{ScopedBackupReport, ScopedRestoreReport};

/// Writes a backup of tenant `id` that holds what `scope` says: `tenant:backup <id> --scope=<scope>`.
///
/// # Errors
///
/// [`BackupError`]; no partial file is left. [`BackupError::OnlyDatabase`] names the database backup
/// that a failed backup of both had finished.
pub async fn backup_scope(
    id: &str,
    scope: BackupScope,
    stop: StopFlag,
) -> Result<ScopedBackupReport, BackupError> {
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
    let backups = setup.scoped(TenantBackups {
        backend: &*backend,
        connections: &*connections,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop,
    });
    backups.backup(id, scope, now.as_secs()).await
}

/// Puts what a backup holds in the place of the tenant's current data, with the guards of
/// [`restore`](super::restore). The end of the file name says what it holds, and nothing else changes.
///
/// # Errors
///
/// [`BackupError`]; its text says whether the earlier data is still in place.
pub async fn restore_scope(
    request: &RestoreRequest<'_>,
    allow_routines: bool,
    stop: StopFlag,
) -> Result<ScopedRestoreReport, BackupError> {
    let admin = laravel::resolve::<dyn TenantAdmin>()
        .await
        .map_err(setup_error)?;
    restore_scope_with(&*admin, request, allow_routines, stop).await
}

/// [`restore_scope`] with this [`TenantAdmin`], for tenants whose admin is not in the container.
pub(crate) async fn restore_scope_with(
    admin: &dyn TenantAdmin,
    request: &RestoreRequest<'_>,
    allow_routines: bool,
    stop: StopFlag,
) -> Result<ScopedRestoreReport, BackupError> {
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
    let backups = setup.scoped(TenantBackups {
        backend: &*backend,
        connections: &*connections,
        runner: &*runner,
        engine: &setup.engine,
        location: &setup.location,
        settings: &setup.settings,
        stop,
    });
    backups.restore(admin, request).await
}
