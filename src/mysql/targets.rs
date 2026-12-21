//! Connections to a migration target and the migration sets a target expects.

use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection, Migrations};
use laravel_database::db::migrations::MigrationsInternals as _;

use crate::backend::BackendResult;
use crate::modules::TenantModules;
use crate::plan::Target;
use crate::tenant::TenantId;

use super::backend::MysqlBackend;
use super::central::{connection, fail, fetch_row};

/// Registered migration names, in run order (the migrator sorts by name).
pub(super) fn names(set: &Migrations) -> Vec<String> {
    set.by_name()
        .keys()
        .map(|name| (*name).to_owned())
        .collect()
}

/// How long a locked run waits for another run on the same target.
pub(super) const LOCK_WAIT: Duration = Duration::from_secs(30);

impl MysqlBackend {
    /// The enabled modules of a tenant, read from `tenant_modules`. Core is always included.
    pub(super) async fn tenant_modules(&self, id: &str) -> BackendResult<TenantModules> {
        let conn = connection(&self.settings.central_connection)?;
        let rows = conn
            .query("SELECT module_key FROM tenant_modules WHERE tenant_id = ? ORDER BY module_key")
            .bind(id)
            .use_write_connection()
            .select()
            .await
            .map_err(|e| fail("reading the tenant's modules failed", e))?;
        let keys = rows
            .iter()
            .map(|r| r.try_get::<String>("module_key"))
            .collect::<laravel::Result<Vec<_>>>()
            .map_err(|e| fail("reading the tenant's modules failed", e))?;
        TenantModules::from_selection(&self.catalog, keys.iter().map(String::as_str))
            .map_err(|e| fail("the tenant's modules do not match the catalog", e))
    }

    /// The migration set `target` expects. A tenant gets only its enabled modules (D-001).
    pub(super) async fn set_for(&self, target: &Target) -> BackendResult<Migrations> {
        match target {
            Target::Central => Ok(self.central.clone()),
            Target::Tenant(id) => {
                let modules = self.tenant_modules(id).await?;
                self.modules
                    .for_tenant(&self.catalog, &modules)
                    .map_err(|e| fail("the tenant's migration set cannot be built", e))
            }
        }
    }

    /// A connection configuration for `target`: the central connection's own, or the tenant's
    /// built from its row. `max_connections` applies to tenants only.
    pub(super) async fn config_for(
        &self,
        target: &Target,
        max_connections: u32,
    ) -> BackendResult<ConnectionConfig> {
        match target {
            Target::Central => db::manager()
                .configuration(&self.settings.central_connection)
                .map_err(|e| fail("central database connection is unavailable", e)),
            Target::Tenant(id) => {
                let conn = connection(&self.settings.central_connection)?;
                let id = TenantId::new(id.as_str()).map_err(|e| fail("invalid tenant id", e))?;
                let row = fetch_row(&conn, id.as_str())
                    .await?
                    .ok_or_else(|| fail("tenant is unknown", id.as_str()))?;
                let tenant = row
                    .into_tenant(&self.settings)
                    .map_err(|e| fail("tenant cannot be loaded", e))?;
                self.settings
                    .connections
                    .connection_config(&tenant, max_connections)
                    .map_err(|e| fail("tenant database settings are invalid", e))
            }
        }
    }

    /// An unregistered connection to `target`. The caller closes it.
    pub(super) async fn open(
        &self,
        target: &Target,
        max_connections: u32,
    ) -> BackendResult<Connection> {
        let config = self.config_for(target, max_connections).await?;
        db::manager()
            .connect(config)
            .map_err(|e| fail("opening the database connection failed", e))
    }
}
