//! The framework connection configuration for a PostgreSQL tenant.

use std::fmt;

use laravel::config::database::{ConnectionConfig, PostgresOptions, SslMode};

use super::endpoint::split_pg_endpoint;
use super::identifier::validate_pg_identifier;
use crate::middleware::ConnectionSettings;
use crate::tenant::Tenant;

/// Timeouts and TLS mode for PostgreSQL tenant connections. Holds no credential, so its `Debug`
/// is safe to log.
#[derive(Debug, Clone, Copy)]
pub struct PostgresConnectionSettings {
    /// Acquire and idle timeouts (`TENANCY_PRO_POOL_*`), shared with the MySQL path.
    pub timeouts: ConnectionSettings,
    /// TLS mode. Defaults to [`SslMode::Require`] (never falls back to plaintext); override with
    /// [`PostgresConnectionSettings::with_ssl_mode`].
    pub ssl_mode: SslMode,
}

impl PostgresConnectionSettings {
    /// Settings with `timeouts` and TLS required ([`SslMode::Require`]).
    pub fn new(timeouts: ConnectionSettings) -> Self {
        Self {
            timeouts,
            ssl_mode: SslMode::Require,
        }
    }

    /// Uses `mode` for every tenant connection (for example [`SslMode::VerifyFull`]).
    #[must_use]
    pub fn with_ssl_mode(mut self, mode: SslMode) -> Self {
        self.ssl_mode = mode;
        self
    }

    /// The framework connection configuration for `tenant`, with a pool of at most
    /// `max_connections`. The password is exposed only here, to hand it to the driver options.
    ///
    /// # Errors
    ///
    /// [`PgConfigError`] when the host is malformed, the database name breaks PostgreSQL's rules
    /// or the login user is empty. Nothing is defaulted: an empty user would otherwise become the
    /// driver's default `postgres` superuser.
    pub fn connection_config(
        &self,
        tenant: &Tenant,
        max_connections: u32,
    ) -> Result<ConnectionConfig, PgConfigError> {
        let db = &tenant.database;
        let (host, port) = split_pg_endpoint(&db.host).map_err(|_| PgConfigError::Host)?;
        let database =
            validate_pg_identifier(db.name.as_str()).map_err(|_| PgConfigError::Database)?;
        if db.username.is_empty() {
            return Err(PgConfigError::Username);
        }
        let options = PostgresOptions::new()
            .host(host)
            .port(port)
            .username(db.username.as_str())
            .password(db.password.expose())
            .database(database)
            .ssl_mode(self.ssl_mode);
        let mut config = ConnectionConfig::postgres(options).max_connections(max_connections);
        config.acquire_timeout = self.timeouts.acquire_timeout;
        config.idle_timeout = Some(self.timeouts.idle_timeout);
        Ok(config)
    }
}

/// A tenant's PostgreSQL settings cannot be used. Messages are fixed and carry no tenant data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PgConfigError {
    /// The host is not a valid `host[:port]`.
    Host,
    /// The database name breaks PostgreSQL's identifier rules.
    Database,
    /// The login user is empty.
    Username,
}

impl fmt::Display for PgConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Host => "tenant database host is invalid",
            Self::Database => "tenant database name is invalid for PostgreSQL",
            Self::Username => "tenant database user is empty",
        })
    }
}

impl std::error::Error for PgConfigError {}
