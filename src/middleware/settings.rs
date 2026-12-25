//! Timeouts and connection configuration for tenant connections.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{PoisonError, RwLock};

use laravel::config::database::{ConnectionConfig, MySqlOptions, Source, SslMode};
use laravel::time::ExactDuration;

use crate::config::TenancyConfig;
use crate::database::endpoint::split_endpoint;
use crate::tenant::Tenant;

/// Timeouts applied to every tenant connection.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionSettings {
    /// `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT`: how long a query waits for a connection.
    pub acquire_timeout: ExactDuration,
    /// `TENANCY_PRO_POOL_IDLE_TIMEOUT`: how long an unused physical connection stays open.
    pub idle_timeout: ExactDuration,
}

impl ConnectionSettings {
    /// Reads the timeouts from the tenancy configuration.
    pub fn from_config(config: &TenancyConfig) -> Self {
        Self {
            acquire_timeout: config.pool_acquire_timeout,
            idle_timeout: config.pool_idle_timeout,
        }
    }

    /// The framework connection configuration for `tenant`. The password is exposed only
    /// here, to hand it to the driver options; `ConnectionConfig`'s `Debug` redacts the
    /// source (`laravel-rust-core-0.5.0/src/config/database.rs:543-560`, `:1178-1195`).
    ///
    /// # Errors
    ///
    /// [`HostError`] when the tenant's host is malformed; nothing is defaulted.
    pub fn connection_config(
        &self,
        tenant: &Tenant,
        max_connections: u32,
    ) -> Result<ConnectionConfig, HostError> {
        let db = &tenant.database;
        let (host, port) = split_host_port(&db.host)?;
        let options = MySqlOptions::new()
            .host(host)
            .port(port)
            .username(db.username.as_str())
            .password(db.password.expose())
            .database(db.name.as_str());
        let options = match verified_ca(host, port) {
            Some(ca) => options.ssl_mode(SslMode::VerifyFull).ssl_root_cert(&ca),
            None => options,
        };
        let mut config = ConnectionConfig::mysql(options).max_connections(max_connections);
        config.acquire_timeout = self.acquire_timeout;
        config.idle_timeout = Some(self.idle_timeout);
        Ok(config)
    }
}

/// Tenant servers whose certificate must be verified, by lower-cased host and port, with the CA
/// file. Entries are only ever added or replaced, so a connection never loses the requirement.
static VERIFIED: RwLock<BTreeMap<(String, u16), String>> = RwLock::new(BTreeMap::new());

/// From now on every MySQL and MariaDB tenant configuration for `server` (`host[:port]`) verifies
/// the certificate and host name against `ca_file`.
#[cfg_attr(not(feature = "mysql"), allow(dead_code))]
pub(crate) fn require_verified_tls(server: &str, ca_file: &str) -> Result<(), HostError> {
    let (host, port) = split_host_port(server)?;
    VERIFIED
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((host.to_ascii_lowercase(), port), ca_file.to_owned());
    Ok(())
}

fn verified_ca(host: &str, port: u16) -> Option<String> {
    VERIFIED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&(host.to_ascii_lowercase(), port))
        .cloned()
}

/// `config` for a MariaDB server: the same options, with MariaDB's SQL
/// (`laravel-rust-0.5.0/docs/database.md`, "their SQL syntax differs in places").
pub(crate) fn as_mariadb(mut config: ConnectionConfig) -> ConnectionConfig {
    config.source = match config.source {
        Source::MySql(options) => Source::MariaDb(options),
        other => other,
    };
    config
}

/// A tenant's database settings cannot be used. The message never contains the host or any other
/// tenant data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostError;

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("tenant database settings are invalid")
    }
}

impl std::error::Error for HostError {}

/// Splits the tenant's host text with the crate's one endpoint parser
/// ([`crate::database::endpoint::split_endpoint`]), so the connection, `tenant:backup` and
/// `tenant:restore` agree on what a host means. Anything that parser refuses is [`HostError`];
/// a missing port is the MySQL default 3306, never a guess.
fn split_host_port(raw: &str) -> Result<(&str, u16), HostError> {
    split_endpoint(raw).map_err(|_| HostError)
}

#[cfg(feature = "sqlite")]
mod sqlite;

#[cfg(test)]
mod tests;
