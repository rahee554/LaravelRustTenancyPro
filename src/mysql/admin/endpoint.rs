//! Which server the admin connection reaches, and the refusal when a tenant lives elsewhere
//! (security review H1).
//!
//! Every admin statement (`CREATE` and `DROP DATABASE`, `CREATE USER`, `GRANT`, `DROP USER`, the
//! `information_schema` check) runs on `admin_connection`. The tenant's own pool and its
//! migrations use the tenant's stored host and port. If the two differ, the statement lands on the
//! wrong server: `tenant:create --host=B` would create the database on A and migrate B, and
//! `tenant:drop` would drop a same-named database on A. Until the admin steps can open a privileged
//! connection to the tenant's own server, a tenant whose server is not the admin connection's is
//! refused, at create and at drop.
//!
//! Hosts are compared as written (case-insensitive), so `localhost` and `127.0.0.1` count as two
//! servers: a false refusal is safe, a false match is not. An admin connection whose server cannot
//! be read from its configuration (a Unix socket, several write hosts, a URL this module does not
//! parse) refuses every dedicated tenant.

use std::fmt;

use laravel::config::database::{ConnectionConfig, Host, Source};
use laravel::db;

use crate::backend::{BackendError, BackendResult};
use crate::database::endpoint::{join_host_port, split_endpoint};

use crate::mysql::central::fail;
use crate::mysql::settings::MysqlSettings;

/// One database server: a lower-cased host and a port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ServerEndpoint {
    host: String,
    port: u16,
}

impl ServerEndpoint {
    /// Parses `host[:port]` (3306 when no port is given).
    pub(super) fn parse(raw: &str) -> Option<Self> {
        split_endpoint(raw)
            .ok()
            .map(|(host, port)| Self::new(host, port))
    }

    fn new(host: &str, port: u16) -> Self {
        Self {
            host: host.to_ascii_lowercase(),
            port,
        }
    }
}

impl fmt::Display for ServerEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match join_host_port(&self.host, self.port) {
            Ok(joined) => f.write_str(&joined),
            Err(_) => write!(f, "{}:{}", self.host, self.port),
        }
    }
}

const UNKNOWN_ADMIN: &str = "refusing: the server of the admin database connection cannot be \
    determined (it uses a socket, several write hosts or an unparsed URL), so TenancyPro cannot \
    prove that database and account statements reach the tenant's server; configure \
    `admin_connection` with one TCP host and port";

/// The server the admin connection writes to, read from its registered configuration.
pub(super) fn admin_endpoint(settings: &MysqlSettings) -> BackendResult<ServerEndpoint> {
    let config = db::manager()
        .configuration(&settings.admin_connection)
        .map_err(|e| fail("admin database connection is unavailable", e))?;
    config_endpoint(&config).ok_or_else(|| BackendError::new(UNKNOWN_ADMIN))
}

/// The server a connection configuration writes to, or `None` when it cannot be told for sure.
/// Mirrors the framework: a write endpoint replaces the source's host, and keeps the source's port
/// when the address has none.
pub(super) fn config_endpoint(config: &ConnectionConfig) -> Option<ServerEndpoint> {
    let (host, port, socket) = match &config.source {
        Source::MySql(o) | Source::MariaDb(o) => (o.host.clone(), o.port, o.socket.is_some()),
        Source::Url(url) => {
            let e = url_endpoint(url)?;
            (e.host, e.port, false)
        }
        _ => return None,
    };
    match config.write.as_ref().map(|w| w.hosts.as_slice()) {
        None | Some([]) => (!socket).then(|| ServerEndpoint::new(&host, port)),
        Some([Host::Address(address)]) => address_endpoint(address, port),
        Some([Host::Url(url)]) => url_endpoint(url),
        Some(_) => None,
    }
}

/// `host`, `host:port`, `[v6]` or `[v6]:port`; the port falls back to `base_port`.
fn address_endpoint(address: &str, base_port: u16) -> Option<ServerEndpoint> {
    let (host, port) = split_endpoint(address).ok()?;
    let explicit = match address.strip_prefix('[') {
        Some(rest) => rest.contains("]:"),
        None => address.matches(':').count() == 1,
    };
    Some(ServerEndpoint::new(
        host,
        if explicit { port } else { base_port },
    ))
}

/// The server of a `mysql://` or `mariadb://` URL. Refuses (returns `None`) a URL without a host,
/// with a percent-encoded host, or with a `socket` parameter.
fn url_endpoint(url: &str) -> Option<ServerEndpoint> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "mysql" | "mariadb") {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if tail.contains("socket=") {
        return None;
    }
    let address = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if address.is_empty() || address.contains('%') {
        return None;
    }
    address_endpoint(address, crate::database::DEFAULT_PORT)
}

/// Refuses unless `tenant_host` (the tenant's `host[:port]`) is the admin connection's server.
pub(super) fn ensure_same_server(admin: &ServerEndpoint, tenant_host: &str) -> BackendResult<()> {
    let tenant = ServerEndpoint::parse(tenant_host)
        .ok_or_else(|| BackendError::new("refusing: the tenant's database host is invalid"))?;
    if tenant == *admin {
        return Ok(());
    }
    Err(BackendError::new(format!(
        "refusing: the tenant's database server `{tenant}` is not the admin connection's server \
         `{admin}`. TenancyPro creates and drops databases and accounts on the admin connection \
         only, so a tenant on another server is not supported yet; point `admin_connection` at \
         that server, or place the tenant on `{admin}`"
    )))
}

#[cfg(test)]
mod tests {
    use laravel::config::database::{Endpoint, MySqlOptions};

    use super::*;

    fn at(host: &str, port: u16) -> ServerEndpoint {
        ServerEndpoint::new(host, port)
    }

    fn typed(host: &str, port: u16) -> ConnectionConfig {
        ConnectionConfig::mysql(MySqlOptions::new().host(host).port(port))
    }

    #[test]
    fn typed_options_give_their_host_and_port() {
        assert_eq!(
            config_endpoint(&typed("DB.internal", 3307)),
            Some(at("db.internal", 3307))
        );
        let socket = ConnectionConfig::mysql(MySqlOptions::new().socket("/run/mysqld.sock"));
        assert_eq!(
            config_endpoint(&socket),
            None,
            "a socket cannot be compared"
        );
    }

    #[test]
    fn a_write_endpoint_replaces_the_host_and_keeps_the_port_unless_given() {
        let c = typed("primary", 3310).write(Endpoint::hosts(["writer"]));
        assert_eq!(config_endpoint(&c), Some(at("writer", 3310)));
        let c = typed("primary", 3310).write(Endpoint::hosts(["writer:3320"]));
        assert_eq!(config_endpoint(&c), Some(at("writer", 3320)));
        let c = typed("primary", 3310).write(Endpoint::hosts(["[::1]"]));
        assert_eq!(config_endpoint(&c), Some(at("::1", 3310)));
        let c = typed("primary", 3310).write(Endpoint::hosts(["a", "b"]));
        assert_eq!(
            config_endpoint(&c),
            None,
            "two writers: unknown which one runs the DDL"
        );
    }

    #[test]
    fn urls_are_read_without_their_credentials() {
        let c = ConnectionConfig::new("mysql://root:p%40ss@Db.Example:3307/central");
        assert_eq!(config_endpoint(&c), Some(at("db.example", 3307)));
        let c = ConnectionConfig::new("mariadb://root@db/central?ssl-mode=require");
        assert_eq!(config_endpoint(&c), Some(at("db", 3306)));
        let c = ConnectionConfig::new("mysql://[::1]:3309/central");
        assert_eq!(config_endpoint(&c), Some(at("::1", 3309)));
        for refused in [
            "mysql:///central",
            "mysql://root@db/central?socket=/tmp/mysql.sock",
            "mysql://root@d%62/central",
            "postgres://root@db/central",
            "not a url",
        ] {
            assert_eq!(
                config_endpoint(&ConnectionConfig::new(refused)),
                None,
                "{refused}"
            );
        }
    }

    #[test]
    fn a_tenant_on_another_server_is_refused_with_a_clear_reason() {
        let admin = at("db.internal", 3306);
        assert!(ensure_same_server(&admin, "DB.internal").is_ok());
        assert!(ensure_same_server(&admin, "db.internal:3306").is_ok());
        let err = ensure_same_server(&admin, "other-db")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("`other-db`") && err.contains("`db.internal`"),
            "{err}"
        );
        assert!(err.contains("not supported yet"), "{err}");
        assert!(ensure_same_server(&admin, "db.internal:3307").is_err());
        assert!(
            ensure_same_server(&admin, "127.0.0.1").is_err(),
            "no guessing about aliases"
        );
        assert!(ensure_same_server(&admin, "db:0").is_err());
    }

    #[test]
    fn endpoints_print_without_the_default_port() {
        assert_eq!(at("db", 3306).to_string(), "db");
        assert_eq!(at("db", 3307).to_string(), "db:3307");
        assert_eq!(at("::1", 3307).to_string(), "[::1]:3307");
    }
}
