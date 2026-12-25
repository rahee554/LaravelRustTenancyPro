//! One database engine that serves tenant databases, shared by every path that
//! registers a tenant connection: the HTTP [`TenantConnection`] and the queue worker's
//! [`TenantJobRuntime`] (`tenant:<id>`), and `tenant:seed` (its private `seed:tenant:<id>`)
//! (ADR-0009).
//!
//! An application with one engine gives the same value to all three. One with several gives them
//! the same [`TenantEngines`](super::TenantEngines), which picks the engine stored with the tenant
//! (ADR-0012). Either way a tenant's request, its queued jobs and its seeders build the same
//! connection configuration, and an engine never opens a tenant whose record names another one.
//! Framework facts: `ConnectionConfig::source` is a public, `#[non_exhaustive]` enum with a
//! `MySql` variant under `database-mysql` (always on with `laravel`), a `Sqlite` variant under
//! `database-sqlite` and a `Postgres` variant under `database-postgres`
//! (`laravel-rust-core-0.5.0/src/config/database.rs:581-598`); `SqliteOptions`
//! has a public `filename` (`:1066`).
//!
//! [`TenantConnection`]: super::TenantConnection
//! [`TenantJobRuntime`]: crate::queue::TenantJobRuntime

use std::path::Path;
#[cfg(feature = "sqlite")]
use std::sync::Arc;

use laravel::config::database::ConnectionConfig;
use laravel::time::ExactDuration;

use super::settings::{ConnectionSettings, HostError, as_mariadb};
use crate::pool::ConnectionEngine;
#[cfg(feature = "postgres")]
use crate::postgres::PostgresConnectionSettings;
#[cfg(feature = "sqlite")]
use crate::sqlite::SqliteDirectory;
use crate::tenant::{DatabaseName, Tenant, TenantId};

/// An engine this process serves tenant databases on. `Debug` prints no path.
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
    /// MariaDB, with the same tenant record. The framework writes other SQL for it: with
    /// [`MySql`](Self::MySql) on a MariaDB server an upsert fails, and with it the `database`
    /// session driver, so every tenant page answers 500.
    MariaDb,
    /// One SQLite file per tenant in this directory (feature `sqlite`), by default in the tenant's
    /// own folder. The tenant record's host,
    /// user and password are not used.
    #[cfg(feature = "sqlite")]
    Sqlite(Arc<SqliteDirectory>),
    /// PostgreSQL (feature `postgres`), with the tenant record's host, user and password. A host
    /// without a port means 5432. The TLS mode is the one in these settings; the timeouts are those
    /// of the layer that opens the connection.
    #[cfg(feature = "postgres")]
    Postgres(PostgresConnectionSettings),
}

impl TenantEngine {
    /// PostgreSQL servers, with `settings`' TLS mode (feature `postgres`).
    #[cfg(feature = "postgres")]
    pub fn postgres(settings: PostgresConnectionSettings) -> Self {
        Self::Postgres(settings)
    }

    /// SQLite files in `directory` (feature `sqlite`).
    #[cfg(feature = "sqlite")]
    pub fn sqlite(directory: SqliteDirectory) -> Self {
        Self::Sqlite(Arc::new(directory))
    }

    /// The engine kind, as the pool budget records it.
    pub fn kind(&self) -> ConnectionEngine {
        match self {
            Self::MySql => ConnectionEngine::MySql,
            Self::MariaDb => ConnectionEngine::MariaDb,
            #[cfg(feature = "sqlite")]
            Self::Sqlite(_) => ConnectionEngine::Sqlite,
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => ConnectionEngine::Postgres,
        }
    }

    /// The `tenant:<id>` connection configuration for `tenant` on this engine, with `settings`'
    /// timeouts and `max_connections`.
    ///
    /// # Errors
    ///
    /// [`HostError`] (fixed text, no path, host or id) when the tenant's record names another
    /// engine, when its host is malformed, when PostgreSQL refuses its database name or empty user,
    /// or when its SQLite file is missing or refused
    /// ([`ConnectionSettings::sqlite_connection_config`]). Nothing falls back to another engine.
    pub fn connection_config(
        &self,
        settings: &ConnectionSettings,
        tenant: &Tenant,
        max_connections: u32,
    ) -> Result<ConnectionConfig, HostError> {
        // A shared tenant has no database of its own on any engine (ADR-0014).
        if tenant.is_shared() {
            return Err(HostError);
        }
        let stored = tenant.database.engine;
        if stored.is_some_and(|stored| stored != self.kind()) {
            return Err(HostError);
        }
        match self {
            Self::MySql => settings.connection_config(tenant, max_connections),
            Self::MariaDb => settings
                .connection_config(tenant, max_connections)
                .map(as_mariadb),
            #[cfg(feature = "sqlite")]
            Self::Sqlite(directory) => settings
                .sqlite_connection_config(directory, tenant, max_connections)
                .map_err(|_| HostError),
            #[cfg(feature = "postgres")]
            Self::Postgres(postgres) => PostgresConnectionSettings {
                timeouts: *settings,
                ..*postgres
            }
            .connection_config(tenant, max_connections)
            .map_err(|_| HostError),
        }
    }

    /// Before a tenant's connection is configured: puts back the SQLite file that a drop which was
    /// cut off left aside. An error is logged; the missing file is then refused as always.
    pub(crate) async fn ready(&self, id: &TenantId, database: &DatabaseName) {
        #[cfg(feature = "sqlite")]
        if let Self::Sqlite(directory) = self
            && let Err(error) = crate::sqlite::dropping::recover(directory, id, database).await
        {
            tracing::error!(%error, "a tenant database could not be put back");
        }
        #[cfg(not(feature = "sqlite"))]
        let _ = (id, database);
    }

    /// What tells one set of SQLite tenant files from another ([`SqliteDirectory::identity`]:
    /// directory and layout); `None` for the other engines. The pool budget
    /// records it ([`ConnectionSink::directory`](crate::pool::ConnectionSink::directory)), so two
    /// SQLite engines of different directories never reuse each other's pool. Never printed.
    pub fn directory(&self) -> Option<&Path> {
        match self {
            Self::MySql | Self::MariaDb => None,
            #[cfg(feature = "sqlite")]
            Self::Sqlite(directory) => Some(directory.identity()),
            #[cfg(feature = "postgres")]
            Self::Postgres(_) => None,
        }
    }

    /// Whether `other` opens the same databases: the same kind and, for SQLite, the same canonical
    /// directory and layout, for PostgreSQL also the same TLS mode. The queue worker refuses a job
    /// when its own engine and the container's disagree.
    pub fn same_as(&self, other: &Self) -> bool {
        #[cfg(feature = "postgres")]
        if let (Self::Postgres(own), Self::Postgres(other)) = (self, other) {
            return own.ssl_mode == other.ssl_mode;
        }
        self.kind() == other.kind() && self.directory() == other.directory()
    }

    /// Whether `registered`, a connection configuration already in the database manager, is
    /// exactly the connection this engine would build for `tenant`
    /// ([`connection_config`](Self::connection_config)): the same source kind and target (MySQL or
    /// PostgreSQL host, port, socket, user, password and database; the SQLite file, writable and never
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
