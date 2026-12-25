//! A `tenants` row and its conversion to a [`Tenant`], independent of any database.

use std::fmt;

use laravel::db::Row;

use crate::database::endpoint::{
    DEFAULT_PORT, POSTGRES_PORT, host_with_port, join_host_port, split_endpoint_or,
};
use crate::database_mode::{DatabaseMode, DatabaseModeError, DatabasePlacement};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

use super::settings::MysqlSettings;

/// The columns this crate reads, as stored.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct TenantRow {
    pub id: String,
    pub database: Option<String>,
    pub status: String,
    pub mode: Option<String>,
    pub host: Option<String>,
    pub port: Option<i64>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// The host part of the account `tenant:create` made (ADR-0005), or `None` when it made none.
    pub user_host: Option<String>,
    /// The engine of the tenant's database, or `None` for the application's default (ADR-0012).
    pub engine: Option<String>,
}

impl fmt::Debug for TenantRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantRow")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl TenantRow {
    /// The select list that [`row_from`] reads.
    pub(super) const COLUMNS: &'static str = "id, `database`, status, database_mode, db_host, \
        db_port, db_username, db_password, db_user_host, db_engine";
}

/// Reads a [`TenantRow`] from a result row selected with [`TenantRow::COLUMNS`].
pub(super) fn row_from(row: &Row) -> laravel::Result<TenantRow> {
    Ok(TenantRow {
        id: row.try_get("id")?,
        database: row.try_get("database")?,
        status: row.try_get("status")?,
        mode: row.try_get("database_mode")?,
        host: row.try_get("db_host")?,
        port: row.try_get("db_port")?,
        username: row.try_get("db_username")?,
        password: row.try_get("db_password")?,
        user_host: row.try_get("db_user_host")?,
        engine: row.try_get("db_engine")?,
    })
}

/// Why a stored row cannot become a tenant. The text never repeats a stored value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RowError {
    /// The id is not a valid tenant id.
    Id,
    /// The status is not one of the four values.
    Status,
    /// The database name is invalid.
    Database,
    /// The row names the central database (security review L5). Never served, never dropped.
    CentralDatabase,
    /// The mode is missing, unknown or inconsistent with the other columns (ADR-0006 R1 to R4).
    Mode(DatabaseModeError),
    /// The tenant is in `default` mode, and the operator has not enabled it or the caller needs a
    /// database of the tenant's own (ADR-0006, ADR-0014).
    DefaultModeNotServed,
    /// The host, or the host and port together, is invalid.
    Host,
    /// A user without a password, a password without a user, or neither for a PostgreSQL tenant.
    Credentials,
    /// The engine is not one of `mysql`, `mariadb`, `pgsql` and `sqlite`. Never read as a default.
    Engine,
}

impl fmt::Display for RowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Id => f.write_str("stored tenant id is invalid"),
            Self::Status => f.write_str("stored tenant status is invalid"),
            Self::Database => f.write_str("stored tenant database name is invalid"),
            Self::CentralDatabase => f.write_str("stored tenant database is the central database"),
            Self::Mode(e) => write!(f, "stored tenant database mode is refused: {e}"),
            Self::DefaultModeNotServed => f.write_str(
                "tenant uses the shared database (default mode), which is not enabled or not \
                 supported here",
            ),
            Self::Host => f.write_str("stored tenant database host or port is invalid"),
            Self::Credentials => {
                f.write_str("stored tenant database user and password must be set together")
            }
            Self::Engine => f.write_str("stored tenant database engine is unknown"),
        }
    }
}

impl std::error::Error for RowError {}

impl TenantRow {
    /// The validated tenant id.
    pub(super) fn tenant_id(&self) -> Result<TenantId, RowError> {
        TenantId::new(self.id.clone()).map_err(|_| RowError::Id)
    }

    /// The stored engine; `None` when the row names none, which means the application's default. An
    /// unknown name, another case or an empty text is an error.
    pub(super) fn engine(&self) -> Result<Option<ConnectionEngine>, RowError> {
        self.engine
            .as_deref()
            .map(str::parse::<ConnectionEngine>)
            .transpose()
            .map_err(|_| RowError::Engine)
    }

    /// The stored placement. Every inconsistency is an error; nothing is defaulted (ADR-0006).
    pub(super) fn placement(
        &self,
        settings: &MysqlSettings,
    ) -> Result<DatabasePlacement, RowError> {
        self.engine()?;
        let dedicated = match &self.database {
            Some(name) => Some(self.database_settings(name, settings)?),
            None => None,
        };
        DatabasePlacement::from_parts(self.mode.as_deref(), dedicated).map_err(RowError::Mode)
    }

    /// The server this tenant's database lives on, as `host[:port]`: the row's host and port, each
    /// falling back to the server defaults. Those name the MySQL server, so a row stored as
    /// PostgreSQL must have a host of its own; its port is then always written, 5432 when the row
    /// has none. A SQLite tenant is on no server: empty.
    pub(super) fn server(&self, settings: &MysqlSettings) -> Result<String, RowError> {
        let engine = self.engine()?;
        let (base, default_port) = match engine {
            Some(ConnectionEngine::Sqlite) => return Ok(String::new()),
            Some(ConnectionEngine::Postgres) => {
                (self.host.as_deref().ok_or(RowError::Host)?, POSTGRES_PORT)
            }
            _ => (
                self.host.as_deref().unwrap_or(&settings.server.host),
                DEFAULT_PORT,
            ),
        };
        let (bare, base_port) =
            split_endpoint_or(base, default_port).map_err(|_| RowError::Host)?;
        let port = match self.port {
            Some(p) => u16::try_from(p)
                .ok()
                .filter(|p| *p != 0)
                .ok_or(RowError::Host)?,
            None => base_port,
        };
        if engine == Some(ConnectionEngine::Postgres) {
            host_with_port(bare, port)
        } else {
            join_host_port(bare, port)
        }
        .map_err(|_| RowError::Host)
    }

    fn database_settings(
        &self,
        name: &str,
        settings: &MysqlSettings,
    ) -> Result<TenantDatabase, RowError> {
        let name = DatabaseName::new(name).map_err(|_| RowError::Database)?;
        if name
            .as_str()
            .eq_ignore_ascii_case(&settings.central_database)
        {
            return Err(RowError::CentralDatabase);
        }
        let engine = self.engine()?;
        let host = self.server(settings)?;
        let defaults = &settings.server;
        let (username, password) = match (&self.username, &self.password) {
            // A SQLite file has no login. The MySQL server's own is never handed to another engine.
            _ if engine == Some(ConnectionEngine::Sqlite) => (String::new(), Secret::new("")),
            (None, None) if engine != Some(ConnectionEngine::Postgres) => {
                (defaults.username.clone(), defaults.password.clone())
            }
            (Some(user), Some(pass)) if !user.is_empty() && !pass.is_empty() => {
                (user.clone(), Secret::new(pass.as_str()))
            }
            _ => return Err(RowError::Credentials),
        };
        Ok(TenantDatabase {
            host,
            name,
            username,
            password,
            engine,
        })
    }

    /// The tenant's database settings. A default-mode tenant has none here.
    pub(super) fn database(&self, settings: &MysqlSettings) -> Result<TenantDatabase, RowError> {
        match self.placement(settings)? {
            DatabasePlacement::Dedicated(db) => Ok(db),
            DatabasePlacement::Default => Err(RowError::DefaultModeNotServed),
        }
    }

    /// The whole tenant, ready for the registry. A default-mode tenant is a [`Tenant::shared`], and
    /// only when the operator enabled that mode.
    pub(super) fn into_tenant(self, settings: &MysqlSettings) -> Result<Tenant, RowError> {
        let id = self.tenant_id()?;
        let status = self
            .status
            .parse::<TenantStatus>()
            .map_err(|_| RowError::Status)?;
        if settings.policy.default_enabled()
            && self.placement(settings)? == DatabasePlacement::Default
        {
            return Ok(Tenant::shared(id, status));
        }
        let database = self.database(settings)?;
        Ok(Tenant {
            id,
            status,
            database,
        })
    }

    /// The stored mode, if it is valid.
    pub(super) fn mode(&self) -> Result<DatabaseMode, RowError> {
        self.mode
            .as_deref()
            .ok_or(RowError::Mode(DatabaseModeError::MissingMode))?
            .parse()
            .map_err(RowError::Mode)
    }
}

#[cfg(test)]
mod tests;
