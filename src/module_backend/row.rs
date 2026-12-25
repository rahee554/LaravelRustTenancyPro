//! A central `tenants` row, read with the query builder, and its conversion to a [`Tenant`].
//! The refusals and their texts are those of the MySQL backend.

use laravel::db::col;

use crate::backend::{BackendError, BackendResult};
use crate::database::endpoint::{POSTGRES_PORT, host_with_port, split_endpoint_or};
use crate::database_mode::DatabasePlacement;
use crate::middleware::registered_engines;
use crate::ops::admin::lookup::{connection, failed};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

/// The stored columns. It holds a password, so it is never `Debug`.
#[derive(Clone, Default)]
pub(crate) struct TenantRow {
    pub(super) id: String,
    pub(super) database: Option<String>,
    pub(super) status: String,
    pub(super) mode: Option<String>,
    pub(super) host: Option<String>,
    pub(super) port: Option<i64>,
    pub(super) username: Option<String>,
    pub(super) password: Option<String>,
    pub(super) engine: Option<String>,
    /// The create of this tenant is not finished.
    pub(super) provisioning: bool,
}

type Columns = (
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
);

/// Whose tenant a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Home {
    Postgres,
    Sqlite,
    /// The other backend's: MySQL or MariaDB.
    Other,
}

fn refused(text: &str) -> BackendError {
    BackendError::new(format!("tenant cannot be loaded: {text}"))
}

const SHARED: &str = "tenant uses the shared database (default mode), which is not supported here; \
     give it a dedicated database, or register your own loader";

/// The stored engine decides; a row that names none is on the default engine.
pub(super) fn home_of(
    stored: Option<&str>,
    default: Option<ConnectionEngine>,
    has_postgres: bool,
    has_other: bool,
) -> BackendResult<Home> {
    let engine = match stored {
        Some(text) => Some(
            text.parse::<ConnectionEngine>()
                .map_err(|_| refused("stored tenant database engine is unknown"))?,
        ),
        None => default,
    };
    match engine {
        Some(ConnectionEngine::Postgres) if has_postgres => Ok(Home::Postgres),
        Some(ConnectionEngine::Sqlite) => Ok(Home::Sqlite),
        _ if has_other => Ok(Home::Other),
        _ => Err(refused(
            "the tenant's database is on an engine this application has no backend for",
        )),
    }
}

/// Where the central tables are.
#[derive(Debug, Clone, Default)]
pub(crate) struct Central {
    connection: Option<String>,
    database: Option<String>,
    /// A PostgreSQL stack is configured; without one its tenants are refused.
    postgres: bool,
}

impl Central {
    /// `connection` of the central tables (`None` is the application's default), and its database
    /// name when no tenant row may name it.
    pub(crate) fn new(connection: Option<String>, database: Option<String>) -> Self {
        Self {
            connection,
            database,
            postgres: false,
        }
    }

    #[cfg(feature = "postgres")]
    pub(crate) fn with_postgres(mut self) -> Self {
        self.postgres = true;
        self
    }

    pub(super) fn name(&self) -> String {
        self.connection
            .clone()
            .unwrap_or_else(|| laravel::config().database.default.clone())
    }

    pub(super) async fn fetch(&self, id: &TenantId) -> BackendResult<Option<TenantRow>> {
        let row = connection(&self.name())?
            .table("tenants")
            .select([
                "id",
                "database",
                "status",
                "database_mode",
                "db_host",
                "db_port",
                "db_username",
                "db_password",
                "db_engine",
                "provisioning",
            ])
            .filter(col("id").eq(id.as_str()))
            .use_write_connection()
            .first::<Columns>()
            .await
            .map_err(failed("reading the tenant"))?;
        // A collation may match another spelling.
        Ok(row.filter(|row| row.0 == id.as_str()).map(
            |(id, database, status, mode, host, port, username, password, engine, provisioning)| {
                TenantRow {
                    id,
                    database,
                    status,
                    mode,
                    host,
                    port,
                    username,
                    password,
                    engine,
                    provisioning,
                }
            },
        ))
    }

    pub(super) async fn home(&self, row: &TenantRow, has_other: bool) -> BackendResult<Home> {
        // Before the engine, so a shared row is told why. Another backend may serve it.
        if !has_other && row.mode.as_deref() == Some("default") {
            return Err(refused(SHARED));
        }
        let engines = registered_engines().await.map_err(|error| {
            tracing::error!(%error, "the tenant database engines cannot be read");
            BackendError::new("refusing: the tenant database engines cannot be read")
        })?;
        let default = engines.map(|engines| engines.default_engine().kind());
        home_of(row.engine.as_deref(), default, self.postgres, has_other)
    }

    /// The tenant of a row of this backend. Every inconsistency is an error.
    pub(super) fn tenant(&self, row: TenantRow, home: Home) -> BackendResult<Tenant> {
        let id =
            TenantId::new(row.id.as_str()).map_err(|_| refused("stored tenant id is invalid"))?;
        let status = row
            .status
            .parse::<TenantStatus>()
            .map_err(|_| refused("stored tenant status is invalid"))?;
        if row.mode.as_deref() == Some("default") {
            return Err(refused(SHARED));
        }
        let dedicated = match &row.database {
            Some(name) => Some(self.database(name, &row, home)?),
            None => None,
        };
        let placement = DatabasePlacement::from_parts(row.mode.as_deref(), dedicated)
            .map_err(|e| refused(&format!("stored tenant database mode is refused: {e}")))?;
        let DatabasePlacement::Dedicated(database) = placement else {
            return Err(refused(SHARED));
        };
        Ok(Tenant {
            id,
            status,
            database,
        })
    }

    fn database(&self, name: &str, row: &TenantRow, home: Home) -> BackendResult<TenantDatabase> {
        let name = DatabaseName::new(name)
            .map_err(|_| refused("stored tenant database name is invalid"))?;
        if self
            .database
            .as_deref()
            .is_some_and(|central| name.as_str().eq_ignore_ascii_case(central))
        {
            return Err(refused("stored tenant database is the central database"));
        }
        let engine = row
            .engine
            .as_deref()
            .map(str::parse::<ConnectionEngine>)
            .transpose()
            .map_err(|_| refused("stored tenant database engine is unknown"))?;
        let (host, username, password) = match home {
            Home::Sqlite => (String::new(), String::new(), Secret::new("")),
            Home::Postgres => {
                let bad = || refused("stored tenant database host or port is invalid");
                let stored = row.host.as_deref().ok_or_else(bad)?;
                let (bare, written) =
                    split_endpoint_or(stored, POSTGRES_PORT).map_err(|_| bad())?;
                let port = match row.port {
                    Some(port) => u16::try_from(port)
                        .ok()
                        .filter(|p| *p != 0)
                        .ok_or_else(bad)?,
                    None => written,
                };
                let host = host_with_port(bare, port).map_err(|_| bad())?;
                match (&row.username, &row.password) {
                    (Some(user), Some(password)) if !user.is_empty() && !password.is_empty() => {
                        (host, user.clone(), Secret::new(password.as_str()))
                    }
                    _ => {
                        return Err(refused(
                            "stored tenant database user and password must be set together",
                        ));
                    }
                }
            }
            Home::Other => return Err(refused("the tenant is another backend's")),
        };
        Ok(TenantDatabase {
            host,
            name,
            username,
            password,
            engine,
        })
    }
}

#[cfg(test)]
mod tests;
