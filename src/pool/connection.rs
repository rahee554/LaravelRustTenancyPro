//! Connection naming and the registration interface the budget calls.

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use crate::scope::TenantScope;
use crate::tenant::{Tenant, TenantId};

/// The connection name a tenant's queries run on, `tenant:<id>`. The id is validated
/// (`[a-z0-9][a-z0-9_-]{0,63}`), so the name cannot collide across tenants.
pub fn tenant_connection_name(scope: &TenantScope) -> String {
    connection_name_of(scope.tenant_id())
}

/// The same name for a tenant id the pool already holds from a resolved [`Tenant`].
pub(crate) fn connection_name_of(tenant: &TenantId) -> String {
    format!("tenant:{}", tenant.as_str())
}

/// The database engine a tenant connection is registered for. The budget records it with each
/// open pool and never hands a pool registered for one engine to a caller of another
/// ([`PoolError::EngineMismatch`](super::PoolError::EngineMismatch)), so an HTTP request and a
/// queued job that share a budget cannot run on each other's driver.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ConnectionEngine {
    /// MySQL (the default `TenantConnection`).
    #[default]
    MySql,
    /// MariaDB (`TenantConnection::with_mariadb`).
    MariaDb,
    /// PostgreSQL (`PostgresTenantConnection`).
    Postgres,
    /// A SQLite file per tenant (ADR-0009).
    Sqlite,
}

impl ConnectionEngine {
    /// Every engine.
    pub const ALL: &'static [Self] = &[Self::MySql, Self::MariaDb, Self::Postgres, Self::Sqlite];

    /// The name in `tenants.db_engine`: `mysql`, `mariadb`, `pgsql` or `sqlite`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MySql => "mysql",
            Self::MariaDb => "mariadb",
            Self::Postgres => "pgsql",
            Self::Sqlite => "sqlite",
        }
    }

    /// MySQL or MariaDB: the engines the MySQL backend and `mysqldump` work on.
    pub(crate) fn is_mysql_family(self) -> bool {
        matches!(self, Self::MySql | Self::MariaDb)
    }
}

impl fmt::Display for ConnectionEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The text is not the exact name of an engine ([`ConnectionEngine::as_str`]). The message never
/// repeats it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownEngine;

impl fmt::Display for UnknownEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the database engine must be mysql, mariadb, pgsql or sqlite")
    }
}

impl std::error::Error for UnknownEngine {}

impl FromStr for ConnectionEngine {
    type Err = UnknownEngine;

    /// The exact name only: another case, a space or an empty text is refused, never guessed.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|engine| engine.as_str() == text)
            .ok_or(UnknownEngine)
    }
}

/// Registers and unregisters tenant connections with the database layer. Called with the budget's
/// lock held: implementations must be quick, non-blocking, and must not use the budget.
pub trait ConnectionSink {
    /// Register `name` as `tenant`'s connection, with a pool of at most `max_connections`. A name
    /// already registered is replaced (a changed login under a lease).
    fn register(&self, name: &str, tenant: &Tenant, max_connections: u32);
    /// Unregister `name`. Its pool closes once its checked-out connections are returned.
    fn unregister(&self, name: &str);
    /// The engine this sink registers connections for. Defaults to MySQL; a sink for another
    /// engine must say so, or the budget would treat its pools as MySQL ones.
    fn engine(&self) -> ConnectionEngine {
        ConnectionEngine::MySql
    }
    /// For an engine with one database file per tenant (SQLite), the canonical directory this
    /// sink opens tenant files in; `None` (the default) for a server engine. The budget records it
    /// with each open pool and refuses a sink with another directory
    /// ([`PoolError::EngineMismatch`](super::PoolError::EngineMismatch)), so two SQLite layers
    /// sharing a budget never reuse each other's file. Never printed.
    fn directory(&self) -> Option<&Path> {
        None
    }
    /// For a tenant on a registered database server, what the connection is pinned to (the server's
    /// certificate authority and trusted identity); `None` (the default) for any other. A pool that
    /// was registered with another value is registered again before it is used, also while it is
    /// leased: it is the same database, verified another way. Never printed.
    fn pin(&self) -> Option<&str> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_name_of_an_engine_is_read() {
        for engine in ConnectionEngine::ALL {
            assert_eq!(engine.as_str().parse(), Ok(*engine));
            assert_eq!(engine.to_string(), engine.as_str());
            for near in [
                engine.as_str().to_uppercase(),
                format!(" {engine}"),
                format!("{engine}\n"),
            ] {
                assert_eq!(near.parse::<ConnectionEngine>(), Err(UnknownEngine));
            }
        }
        for unknown in ["", "default", "postgres", "postgresql", "maria", "sqlite3"] {
            assert_eq!(unknown.parse::<ConnectionEngine>(), Err(UnknownEngine));
        }
    }
}
