//! [`tenant_usage`] over what the container and the environment say.

use super::{EngineMeter, Sources, UsageError, UsageReport, measure, select};
use crate::backend::TenancyBackend;
use crate::backups::Setup;
use crate::config::TenancyConfig;
use crate::middleware::{ConnectionSettings, registered_engines};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::TenantConnections;
use crate::tenant_folder::TenantFolders;

fn setup_error(error: laravel::Error) -> UsageError {
    UsageError::Setup(error.to_string())
}

/// `tenant:usage` for `ids`, or for every tenant when `ids` is empty. It takes the registered
/// `TenancyBackend` and `TenantConnections`, the engines tenants are served on (each tenant is
/// measured on its own), the backup directory that `tenant:backup` uses, and, when registered,
/// `TenantFolders` and `TenantAdmin`. It does not check who is asking: call it only from code an
/// administrator alone can reach. Must run inside the application.
///
/// # Errors
///
/// [`UsageError`] when no report can be made. A tenant that cannot be measured is in the report.
pub async fn tenant_usage(ids: &[String]) -> Result<UsageReport, UsageError> {
    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .map_err(setup_error)?;
    let connections = laravel::resolve::<dyn TenantConnections>()
        .await
        .map_err(setup_error)?;
    let tenants = select(&*backend, ids).await?;
    let setup = Setup::for_backup().await.map_err(setup_error)?;
    let engines = registered_engines()
        .await
        .map_err(|e| UsageError::Setup(e.to_string()))?;
    let config = laravel::config()
        .get::<TenancyConfig>()
        .cloned()
        .unwrap_or_default();
    let meter = EngineMeter::new(engines, ConnectionSettings::from_config(&config));
    let folders = laravel::resolve::<TenantFolders>().await.ok();
    let admin = laravel::resolve::<dyn TenantAdmin>().await.ok();
    let sources = Sources {
        connections: &*connections,
        meter: &meter,
        folders: folders.as_deref(),
        backups: &setup.location,
        central: admin.as_deref().map(|admin| admin.central_database()),
    };
    Ok(UsageReport {
        tenants: measure(&sources, &tenants).await,
    })
}
