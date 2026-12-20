//! Timeouts and connection configuration for tenant connections.

use std::fmt;

use laravel::config::database::{ConnectionConfig, MySqlOptions};
use laravel::time::ExactDuration;

use crate::config::TenancyConfig;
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
    /// source (`laravel-rust-core-0.3.0/src/config/database.rs:447-461`, `:1065-1080`).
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
        let mut options = MySqlOptions::new()
            .host(host)
            .username(db.username.as_str())
            .password(db.password.expose())
            .database(db.name.as_str());
        if let Some(port) = port {
            options = options.port(port);
        }
        let mut config = ConnectionConfig::mysql(options).max_connections(max_connections);
        config.acquire_timeout = self.acquire_timeout;
        config.idle_timeout = Some(self.idle_timeout);
        Ok(config)
    }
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

/// `host`, `host:port` or `[v6]` / `[v6]:port`. A bare value with several colons is an IPv6
/// literal without a port. Anything else is rejected: an empty host, whitespace or control
/// characters in the host, a port that is not digits in 1..=65535, text after `]` other than
/// `:port`. A port is never guessed; the driver default applies only when none is given.
fn split_host_port(raw: &str) -> Result<(&str, Option<u16>), HostError> {
    let (host, port) = if let Some(rest) = raw.strip_prefix('[') {
        let (host, tail) = rest.split_once(']').ok_or(HostError)?;
        ipv6(host)?;
        match tail {
            "" => (host, None),
            _ => (host, Some(tail.strip_prefix(':').ok_or(HostError)?)),
        }
    } else {
        match raw.split_once(':') {
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            Some(_) => {
                ipv6(raw)?;
                (raw, None)
            }
            None => (raw, None),
        }
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(HostError);
    }
    let port = port.map(parse_port).transpose()?;
    Ok((host, port))
}

/// The bracket contents and any bare value with several colons must be an IPv6 address.
fn ipv6(text: &str) -> Result<(), HostError> {
    text.parse::<std::net::Ipv6Addr>()
        .map(|_| ())
        .map_err(|_| HostError)
}

fn parse_port(text: &str) -> Result<u16, HostError> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HostError);
    }
    match text.parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(HostError),
    }
}

#[cfg(test)]
mod tests;
