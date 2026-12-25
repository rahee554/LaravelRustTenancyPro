//! The registry's tenant loader and the backup code's connection lookup, both read from the
//! central `tenants` table.

use std::sync::Arc;

use crate::backend::{BackendError, BoxFuture};
use crate::ops::backup::TenantConnections;
use crate::queue::TenantLoader;
use crate::tenant::{Tenant, TenantDatabase, TenantId};

use super::central::{connection, fail, fetch_row};
use super::servers::verify_tenant;
use super::settings::MysqlSettings;

/// Loads a tenant by id from the central `tenants` table. Plug it into
/// [`TenantJobRuntime::new`](crate::queue::TenantJobRuntime::new) or the registry's lookup.
///
/// Refused as an error, never silently served: a row with no or an unknown mode, a dedicated row
/// without a database, a half set of credentials, or a default-mode tenant while
/// [`MysqlSettings::policy`] does not enable that mode. When it does, the tenant is a
/// [`Tenant::shared`] (ADR-0014).
#[derive(Debug, Clone)]
pub struct MysqlTenantLoader {
    settings: Arc<MysqlSettings>,
}

impl MysqlTenantLoader {
    /// A loader for `settings`.
    pub fn new(settings: Arc<MysqlSettings>) -> Self {
        Self { settings }
    }
}

impl TenantLoader for MysqlTenantLoader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            match fetch_row(&conn, id.as_str()).await? {
                None => Ok(None),
                Some(row) => {
                    let tenant = row
                        .into_tenant(&self.settings)
                        .map_err(|e| fail("tenant cannot be loaded", e))?;
                    verify_tenant(&self.settings, &tenant.database).await?;
                    Ok(Some(tenant))
                }
            }
        })
    }
}

/// Where a tenant's database is, for `tenant:backup` and `tenant:restore`. Unlike the loader it
/// does not look at the tenant's status: a suspended tenant can still be backed up.
#[derive(Debug, Clone)]
pub struct MysqlTenantConnections {
    settings: Arc<MysqlSettings>,
}

impl MysqlTenantConnections {
    /// A lookup for `settings`.
    pub fn new(settings: Arc<MysqlSettings>) -> Self {
        Self { settings }
    }
}

impl TenantConnections for MysqlTenantConnections {
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            let Ok(id) = TenantId::new(tenant_id) else {
                return Ok(None);
            };
            let conn = connection(&self.settings.central_connection)?;
            match fetch_row(&conn, id.as_str()).await? {
                None => Ok(None),
                Some(row) => {
                    let database = row
                        .database(&self.settings)
                        .map_err(|e| fail("tenant database cannot be located", e))?;
                    // The dump and restore tools do not get the server's CA file.
                    if verify_tenant(&self.settings, &database).await? {
                        return Err(BackendError::new(
                            "refusing: backup and restore of a tenant on a registered server are \
                             not supported, because the client tool would not verify its certificate",
                        ));
                    }
                    Ok(Some(database))
                }
            }
        })
    }
}
