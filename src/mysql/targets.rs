//! Connections to a migration target and the migration sets a target expects.

use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection, Driver, Migrations};

use crate::backend::BackendResult;
use crate::identity::admission;
use crate::middleware::as_mariadb;
use crate::modules::TenantModules;
use crate::plan::Target;
use crate::pool::ConnectionEngine;
use crate::tenant::{Tenant, TenantId};

use super::backend::MysqlBackend;
use super::central::{connection, fail, fetch_row};
use super::engine::ensure_mysql;
use super::servers::verify_tenant;
use super::settings::with_stored_login;

pub(super) use crate::module_backend::names;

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
    /// built from its row. `max_connections` applies to tenants only. A tenant that is not on MySQL
    /// or MariaDB is refused, and so is a database that is not the tenant's
    /// ([`crate::identity`]).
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
                let tenant = self.tenant(id).await?;
                let config = self.tenant_config(&tenant, max_connections).await?;
                admission::config(&config, &tenant.id, &tenant.database).await?;
                Ok(config)
            }
        }
    }

    /// The tenant of the central row.
    pub(super) async fn tenant(&self, id: &str) -> BackendResult<Tenant> {
        let conn = connection(&self.settings.central_connection)?;
        let id = TenantId::new(id).map_err(|e| fail("invalid tenant id", e))?;
        fetch_row(&conn, id.as_str())
            .await?
            .ok_or_else(|| fail("tenant is unknown", id.as_str()))?
            .into_tenant(&self.settings)
            .map_err(|e| fail("tenant cannot be loaded", e))
    }

    /// The configuration of `tenant`, whose database is not checked here.
    pub(super) async fn tenant_config(
        &self,
        tenant: &Tenant,
        max_connections: u32,
    ) -> BackendResult<ConnectionConfig> {
        let engine = tenant.database.engine;
        ensure_mysql(engine).await?;
        verify_tenant(&self.settings, &tenant.database).await?;
        let config = self
            .settings
            .connections
            .connection_config(tenant, max_connections)
            .map_err(|e| fail("tenant database settings are invalid", e))?;
        let driver = match engine {
            Some(ConnectionEngine::MariaDb) => Driver::MariaDb,
            Some(_) => Driver::MySql,
            None => {
                let settings = with_stored_login(&self.settings).await?;
                let central = connection(&settings.central_connection)?;
                tenant_driver(&central, &settings.admin_connection)
            }
        };
        Ok(with_sql_of(driver, config))
    }
}

/// Which SQL a tenant whose row names no engine needs. It lives on the server of the admin
/// connection `admin`, so its driver decides; the central one's when this process has none.
fn tenant_driver(central: &Connection, admin: &str) -> Driver {
    connection(admin).map_or_else(|_| central.driver(), |admin| admin.driver())
}

/// `config` with the SQL of `driver`: MariaDB's differs from MySQL's in places.
fn with_sql_of(driver: Driver, config: ConnectionConfig) -> ConnectionConfig {
    match driver {
        Driver::MariaDb => as_mariadb(config),
        _ => config,
    }
}

#[cfg(test)]
mod tests;
