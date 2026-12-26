//! [`PendingEngine`] for MySQL and MariaDB: pre-created databases on the admin connection's server,
//! migrated with the core module's migrations.

use std::sync::Arc;

use laravel::db::{AssertSqlSafe, Connection, Driver};

use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::database_mode::DatabaseMode;
use crate::middleware::{as_mariadb, registered_engines};
use crate::modules::TenantModules;
use crate::pending::PendingEngine;
use crate::plan::Target;
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

use crate::mysql::backend::MysqlBackend;
use crate::mysql::central::{connection, fail};
use crate::mysql::migrate::run_locked;
use crate::mysql::settings::{MysqlSettings, with_stored_login};
use crate::mysql::sql;
use crate::mysql::targets::names;
use crate::mysql::user::detached;

use super::endpoint::{admin_endpoint, ensure_same_server};

pub(in crate::mysql) struct MysqlPendingEngine {
    pub(in crate::mysql) settings: Arc<MysqlSettings>,
    pub(in crate::mysql) backend: Arc<MysqlBackend>,
}

/// Why `driver` cannot pre-create databases here.
fn driver_refusal(driver: Driver) -> Option<String> {
    let engine = match driver {
        Driver::MySql | Driver::MariaDb => return None,
        Driver::Postgres => "PostgreSQL",
        Driver::Sqlite => "SQLite",
    };
    Some(format!(
        "pre-created databases are not supported on {engine}; only MySQL and MariaDB are"
    ))
}

impl MysqlPendingEngine {
    /// This engine with the admin login to use now.
    async fn current(&self) -> BackendResult<Self> {
        Ok(Self {
            settings: with_stored_login(&self.settings).await?,
            backend: self.backend.clone(),
        })
    }

    fn set(&self) -> BackendResult<laravel::db::Migrations> {
        self.backend
            .modules
            .for_tenant(&self.backend.catalog, &TenantModules::core_only())
            .map_err(|e| fail("the core migration set cannot be built", e))
    }

    /// The database is made through the admin connection and migrated through the default tenant
    /// server, so both must be one server.
    fn same_server(&self) -> BackendResult<()> {
        ensure_same_server(&admin_endpoint(&self.settings)?, &self.settings.server.host)
    }

    fn not_central(&self, name: &DatabaseName) -> BackendResult<()> {
        if name
            .as_str()
            .eq_ignore_ascii_case(&self.settings.central_database)
        {
            return Err(BackendError::new("refusing: that is the central database"));
        }
        Ok(())
    }

    /// Runs `f` on a detached admin connection: pre-created databases are on its server only.
    async fn on_admin<T>(
        &self,
        f: impl AsyncFnOnce(&Connection) -> BackendResult<T>,
    ) -> BackendResult<T> {
        let admin = detached(&self.settings.admin_connection)?;
        let out = f(&admin).await;
        admin.close().await;
        out
    }

    async fn run(&self, statement: String, context: &str) -> BackendResult<()> {
        self.on_admin(async |admin| {
            admin
                .query(AssertSqlSafe(statement))
                .statement()
                .await
                .map(|_| ())
                .map_err(|e| fail(context, e))
        })
        .await
    }
}

impl PendingEngine for MysqlPendingEngine {
    fn refusal(&self) -> Option<String> {
        if self.settings.new_tenant_mode != DatabaseMode::Dedicated {
            return Some(
                "new tenants use the default database, so there is nothing to pre-create"
                    .to_owned(),
            );
        }
        match connection(&self.settings.admin_connection) {
            Ok(admin) => driver_refusal(admin.driver()),
            Err(e) => Some(e.to_string()),
        }
    }

    fn matches_new_tenant(&self) -> BoxFuture<'_, BackendResult<bool>> {
        Box::pin(async move {
            let this = self.current().await?;
            let engines = registered_engines()
                .await
                .map_err(|e| fail("refusing", e))?;
            let Some(engines) = engines else {
                return Ok(true);
            };
            let pool = match connection(&this.settings.admin_connection)?.driver() {
                Driver::MariaDb => ConnectionEngine::MariaDb,
                _ => ConnectionEngine::MySql,
            };
            Ok(engines.default_engine().kind() == pool)
        })
    }

    fn new_name(&self) -> BackendResult<DatabaseName> {
        let random = laravel_core::str::try_random(16)
            .map_err(|_| BackendError::new("the system gave no random data"))?;
        DatabaseName::new(format!("tenant_pool_{}", random.to_ascii_lowercase()))
            .map_err(|e| fail("invalid database name", e))
    }

    fn migrations(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move { Ok(names(&self.set()?)) })
    }

    fn create<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let this = self.current().await?;
            this.not_central(name)?;
            this.same_server()?;
            let statement = sql::create_database(name);
            this.run(statement, "creating the pre-created database failed")
                .await
        })
    }

    fn exists<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let this = self.current().await?;
            this.on_admin(async |admin| {
                admin
                    .query("SELECT 1 FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?")
                    .bind(name.as_str())
                    .use_write_connection()
                    .scalar::<i64>()
                    .await
                    .map(|found| found.is_some())
                    .map_err(|e| fail("checking for the pre-created database failed", e))
            })
            .await
        })
    }

    fn migrate<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let this = self.current().await?;
            this.not_central(name)?;
            this.same_server()?;
            let server = &this.settings.server;
            // Not a tenant: only its database settings are used, to build the connection.
            let pending = Tenant {
                id: TenantId::new("pending").map_err(|e| fail("invalid tenant id", e))?,
                status: TenantStatus::Inactive,
                database: TenantDatabase::new(
                    server.host.clone(),
                    name.clone(),
                    server.username.clone(),
                    server.password.clone(),
                ),
            };
            let max = this.settings.tenant_max_connections.max(2);
            let mut config = this
                .settings
                .connections
                .connection_config(&pending, max)
                .map_err(|e| fail("tenant database settings are invalid", e))?;
            if connection(&this.settings.admin_connection)?.driver() == Driver::MariaDb {
                config = as_mariadb(config);
            }
            let set = this.set()?;
            // `:` is not allowed in a tenant id, so this lock name is no tenant's.
            let target = Target::Tenant(format!("pending:{}", name.as_str()));
            run_locked(&target, config, &set, &names(&set)).await
        })
    }

    fn drop_database<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let this = self.current().await?;
            this.not_central(name)?;
            this.same_server()?;
            let statement = sql::drop_database(name);
            this.run(statement, "dropping the pre-created database failed")
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mysql_and_mariadb_can_pre_create() {
        for (driver, refused) in [
            (Driver::MySql, None),
            (Driver::MariaDb, None),
            (Driver::Postgres, Some("PostgreSQL")),
            (Driver::Sqlite, Some("SQLite")),
        ] {
            let text = driver_refusal(driver);
            assert_eq!(text.is_some(), refused.is_some(), "{driver:?}");
            if let (Some(text), Some(engine)) = (text, refused) {
                assert!(text.contains(engine), "{text}");
            }
        }
    }
}
