//! Which database engine serves tenant databases in this process, shared by every path that
//! registers a tenant connection: the HTTP [`TenantConnection`] and the queue worker's
//! [`TenantJobRuntime`] (`tenant:<id>`), and `tenant:seed` (its private `seed:tenant:<id>`)
//! (ADR-0009).
//!
//! One value decides the engine for all three, so a tenant's request, its queued jobs and its
//! seeders build the same connection configuration. The engine is never read from the tenant
//! record. Framework facts: `ConnectionConfig::source` is a public, `#[non_exhaustive]` enum with a
//! `MySql` variant under `database-mysql` (always on with `laravel`) and a `Sqlite` variant under
//! `database-sqlite` (`laravel-rust-core-0.4.0/src/config/database.rs:581-598`); `SqliteOptions`
//! has a public `filename` (`:1066`).
//!
//! [`TenantConnection`]: super::TenantConnection
//! [`TenantJobRuntime`]: crate::queue::TenantJobRuntime

use std::path::Path;
#[cfg(feature = "sqlite")]
use std::sync::Arc;

use laravel::config::database::ConnectionConfig;
use laravel::time::ExactDuration;

use super::settings::{ConnectionSettings, HostError};
use crate::pool::ConnectionEngine;
#[cfg(feature = "sqlite")]
use crate::sqlite::SqliteDirectory;
use crate::tenant::Tenant;

/// The engine of every tenant database this process serves. `Debug` prints no path.
///
/// Build it once and hand the same value to [`TenantConnection`](super::TenantConnection),
/// [`TenantJobRuntime`](crate::queue::TenantJobRuntime) and the container (for `tenant:seed`);
/// [`TenantConnection::engine`](super::TenantConnection::engine) returns the one the middleware
/// uses.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub enum TenantEngine {
    /// MySQL, with the tenant record's host, user and password.
    #[default]
    MySql,
    /// One SQLite file per tenant in this directory (feature `sqlite`). The tenant record's host,
    /// user and password are not used.
    #[cfg(feature = "sqlite")]
    Sqlite(Arc<SqliteDirectory>),
}

impl TenantEngine {
    /// SQLite files in `directory` (feature `sqlite`).
    #[cfg(feature = "sqlite")]
    pub fn sqlite(directory: SqliteDirectory) -> Self {
        Self::Sqlite(Arc::new(directory))
    }

    /// The engine kind, as the pool budget records it.
    pub fn kind(&self) -> ConnectionEngine {
        match self {
            Self::MySql => ConnectionEngine::MySql,
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => ConnectionEngine::Sqlite,
        }
    }

    /// The `tenant:<id>` connection configuration for `tenant` on this engine, with `settings`'
    /// timeouts and `max_connections`.
    ///
    /// # Errors
    ///
    /// [`HostError`] (fixed text, no path, host or id) when the MySQL host is malformed, or when
    /// the tenant's SQLite file is missing or refused
    /// ([`ConnectionSettings::sqlite_connection_config`]). Nothing falls back to another engine.
    pub fn connection_config(
        &self,
        settings: &ConnectionSettings,
        tenant: &Tenant,
        max_connections: u32,
    ) -> Result<ConnectionConfig, HostError> {
        match self {
            Self::MySql => settings.connection_config(tenant, max_connections),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(directory) => settings
                .sqlite_connection_config(directory, tenant, max_connections)
                .map_err(|_| HostError),
        }
    }

    /// The canonical directory of the tenant files for SQLite; `None` for MySQL. The pool budget
    /// records it ([`ConnectionSink::directory`](crate::pool::ConnectionSink::directory)), so two
    /// SQLite engines of different directories never reuse each other's pool. Never printed.
    pub fn directory(&self) -> Option<&Path> {
        match self {
            Self::MySql => None,
            #[cfg(feature = "sqlite")]
            Self::Sqlite(directory) => Some(directory.path()),
        }
    }

    /// Whether `other` opens the same databases: the same kind and, for SQLite, the same canonical
    /// directory. The queue worker refuses a job when its own engine and the container's disagree.
    pub fn same_as(&self, other: &Self) -> bool {
        self.kind() == other.kind() && self.directory() == other.directory()
    }

    /// Whether `registered`, a connection configuration already in the database manager, is
    /// exactly the connection this engine would build for `tenant`
    /// ([`connection_config`](Self::connection_config)): the same source kind and target (MySQL
    /// host, port, socket, user, password and database; the SQLite file, writable and never
    /// created), no `write` or `read` endpoint, no `init_sql` and no password provider. Anything
    /// else (a URL source, another engine, another file or server, a redirected writer, a tenant
    /// file that is now missing or refused) is `false`, so the caller refuses to reuse it. Every
    /// other field is compared too (TLS, charset, journal mode, precision, lifetime, and so on);
    /// only `max_connections`, `acquire_timeout` and `idle_timeout` are not.
    pub fn serves(&self, registered: &ConnectionConfig, tenant: &Tenant) -> bool {
        let neutral = ConnectionSettings {
            acquire_timeout: ExactDuration::default(),
            idle_timeout: ExactDuration::default(),
        };
        match self.connection_config(&neutral, tenant, 1) {
            Ok(expected) => matching::same_target(registered, &expected),
            Err(_) => false,
        }
    }
}

mod matching;
#[cfg(test)]
mod tests;
