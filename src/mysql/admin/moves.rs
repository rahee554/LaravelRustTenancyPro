//! A MySQL or MariaDB server as the source and target of a move ([`crate::moves`]).

use std::sync::Arc;

use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Connection, Driver};

use super::endpoint::{admin_endpoint, ensure_same_server};
use super::remove::{drop_database_and_user, generated_account};
use super::steps::with_admin;
use super::target::admin_target;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::middleware::as_mariadb;
use crate::moves::place::Place;
use crate::moves::server::{MoveServer, NewDatabase};
use crate::mysql::account::tenant_user_name;
use crate::mysql::central::{connection, fail};
use crate::mysql::row::TenantRow;
use crate::mysql::settings::{MysqlSettings, with_stored_login};
use crate::mysql::sql;
use crate::mysql::user::{AccountAdmin as _, create_limited_user, refuse_mariadb};
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

pub(in crate::mysql) struct MysqlMoveServer {
    settings: Arc<MysqlSettings>,
    /// Tenants without a login of their own use the application's default one, which the loader
    /// knows. The login of any other server is stored with the tenant.
    default: bool,
}

impl MysqlMoveServer {
    pub(in crate::mysql) fn new(settings: Arc<MysqlSettings>, default: bool) -> Self {
        Self { settings, default }
    }

    fn not_central(&self, name: &DatabaseName) -> BackendResult<()> {
        let central = &self.settings.central_database;
        if name.as_str().eq_ignore_ascii_case(central) {
            return Err(BackendError::new("refusing: that is the central database"));
        }
        Ok(())
    }

    /// Runs `work` on the admin connection, which is on the server tenants use.
    async fn admin<T>(
        &self,
        work: impl AsyncFnOnce(&Connection) -> BackendResult<T>,
    ) -> BackendResult<T> {
        let target = admin_target(&self.settings, &self.settings.server.host).await?;
        if target.registered_address().is_some() {
            return Err(BackendError::new(
                "refusing: the default tenant server is not the admin connection's server",
            ));
        }
        with_admin(&self.settings, &target, work).await
    }

    fn row(place: &Place) -> TenantRow {
        TenantRow {
            id: "moving".to_owned(),
            database: place.database.clone(),
            status: "active".to_owned(),
            mode: Some("dedicated".to_owned()),
            host: place.host.clone(),
            port: place.port,
            username: place.username.clone(),
            password: place.password.clone(),
            user_host: place.user_host.clone(),
            engine: place.engine.clone(),
        }
    }
}

async fn exists(admin: &Connection, name: &DatabaseName) -> BackendResult<bool> {
    admin
        .query("SELECT 1 FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?")
        .bind(name.as_str())
        .use_write_connection()
        .scalar::<i64>()
        .await
        .map(|found| found.is_some())
        .map_err(|e| fail("asking the server for the new database's name failed", e))
}

impl MoveServer for MysqlMoveServer {
    fn current(&self) -> BoxFuture<'_, BackendResult<Option<Arc<dyn MoveServer>>>> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            Ok(Some(
                Arc::new(Self::new(settings, self.default)) as Arc<dyn MoveServer>
            ))
        })
    }

    fn engine(&self) -> BackendResult<ConnectionEngine> {
        match connection(&self.settings.admin_connection)?.driver() {
            Driver::MariaDb => Ok(ConnectionEngine::MariaDb),
            Driver::MySql => Ok(ConnectionEngine::MySql),
            _ => Err(BackendError::new(
                "the admin connection is not a MySQL or MariaDB connection",
            )),
        }
    }

    fn planned(&self, new: &NewDatabase) -> BackendResult<Place> {
        Ok(Place {
            engine: Some(self.engine()?.as_str().to_owned()),
            database: Some(new.name.as_str().to_owned()),
            host: Some(self.settings.server.host.clone()),
            ..Place::default()
        })
    }

    fn ready<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.not_central(&new.name)?;
            let engine = self.engine()?;
            self.admin(async |admin| {
                // The connection's driver decides the SQL that is written, so it must be right.
                let mariadb = admin.is_mariadb().await?;
                if mariadb != (engine == ConnectionEngine::MariaDb) {
                    return Err(BackendError::new(format!(
                        "refusing: the admin connection is configured for `{engine}` and the \
                         server is the other of MySQL and MariaDB"
                    )));
                }
                if self.settings.db_users.enabled {
                    refuse_mariadb(admin).await?;
                    if admin.user_exists(&tenant_user_name(&new.name)).await? {
                        return Err(BackendError::new("refusing: the new login exists already"));
                    }
                }
                if exists(admin, &new.name).await? {
                    return Err(BackendError::new(
                        "refusing: the new database exists already",
                    ));
                }
                Ok(())
            })
            .await
        })
    }

    fn create<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.not_central(&new.name)?;
            self.admin(async |admin| {
                admin
                    .query(AssertSqlSafe(sql::create_database(&new.name)))
                    .statement()
                    .await
                    .map(|_| ())
                    .map_err(|e| fail("creating the new database failed", e))
            })
            .await
        })
    }

    fn filling(&self, new: &NewDatabase) -> BackendResult<ConnectionConfig> {
        let server = &self.settings.server;
        ensure_same_server(&admin_endpoint(&self.settings)?, &server.host)?;
        // Not a tenant: only its database settings are used, to build the connection.
        let tenant = Tenant {
            id: new.tenant.clone(),
            status: TenantStatus::Inactive,
            database: TenantDatabase::new(
                server.host.clone(),
                new.name.clone(),
                server.username.clone(),
                server.password.clone(),
            ),
        };
        let config = self
            .settings
            .connections
            .connection_config(&tenant, 2)
            .map_err(|e| fail("the tenant server's settings are invalid", e))?;
        Ok(match self.engine()? {
            ConnectionEngine::MariaDb => as_mariadb(config),
            _ => config,
        })
    }

    fn login<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<Place>> {
        Box::pin(async move {
            let server = &self.settings.server;
            let mut place = self.planned(new)?;
            if self.settings.db_users.enabled {
                let made = self
                    .admin(async |admin| {
                        create_limited_user(admin, &new.name, &self.settings.db_users).await
                    })
                    .await?;
                place.username = Some(made.user.as_str().to_owned());
                place.password = Some(made.password.expose().to_owned());
                place.user_host = Some(made.host.as_str().to_owned());
            } else if !self.default {
                place.username = Some(server.username.clone());
                place.password = Some(server.password.expose().to_owned());
            }
            Ok(place)
        })
    }

    fn drop_new<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.not_central(&new.name)?;
            let users = &self.settings.db_users;
            let account = users
                .enabled
                .then(|| (tenant_user_name(&new.name), users.host.clone()));
            self.admin(async |admin| {
                drop_database_and_user(admin, &new.name, account.as_ref()).await
            })
            .await
        })
    }

    fn holds(&self, place: &Place) -> bool {
        let Ok(admin) = admin_endpoint(&self.settings) else {
            return false;
        };
        Self::row(place)
            .server(&self.settings)
            .is_ok_and(|server| ensure_same_server(&admin, &server).is_ok())
    }

    fn open(&self, place: &Place) -> BackendResult<TenantDatabase> {
        let mut database = Self::row(place)
            .database(&self.settings)
            .map_err(|e| fail("the tenant's database cannot be located", e))?;
        database.engine = Some(self.engine()?);
        Ok(database)
    }

    fn drop_kept<'a>(
        &'a self,
        _: &'a TenantId,
        place: &'a Place,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let name = place.name()?;
            self.not_central(&name)?;
            if !self.holds(place) {
                return Err(BackendError::new(
                    "refusing: that database is on another server",
                ));
            }
            let (user, host) = (place.username.as_deref(), place.user_host.as_deref());
            let account = generated_account(&name, user, host)?;
            self.admin(async |admin| drop_database_and_user(admin, &name, account.as_ref()).await)
                .await
        })
    }
}
