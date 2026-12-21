//! The registry's tenant loader and the backup code's connection lookup, both read from the
//! central `tenants` table.

use std::sync::Arc;

use crate::backend::{BackendError, BoxFuture};
use crate::ops::backup::TenantConnections;
use crate::queue::TenantLoader;
use crate::tenant::{Tenant, TenantDatabase, TenantId};

use super::central::{connection, fail, fetch_row};
use super::settings::MysqlSettings;

/// Loads a tenant by id from the central `tenants` table. Plug it into
/// [`TenantJobRuntime::new`](crate::queue::TenantJobRuntime::new) or the registry's lookup.
///
/// Refused as an error, never silently served: a row with no or an unknown mode, a dedicated row
/// without a database, a half set of credentials, or a default-mode tenant (ADR-0006: the registry
/// cannot serve those yet).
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
                Some(row) => row
                    .into_tenant(&self.settings)
                    .map(Some)
                    .map_err(|e| fail("tenant cannot be loaded", e)),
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
                Some(row) => row
                    .database(&self.settings)
                    .map(Some)
                    .map_err(|e| fail("tenant database cannot be located", e)),
            }
        })
    }
}
