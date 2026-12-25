//! Which server an admin statement for a tenant runs on, and with which connection.
//!
//! The admin connection's server is used as before. Any other server must be in the registry,
//! trusted, carry an intact seal and show its trusted identity, on the connection that is used;
//! otherwise the refusal of security review H1 stands.
//! A stored engine other than MySQL or MariaDB is refused before anything is sent (ADR-0012), and
//! a tenant on a registered server must not name another engine than the server's.

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Connection};

use crate::backend::{BackendError, BackendResult};
use crate::middleware::require_verified_tls;
use crate::pool::ConnectionEngine;
use crate::servers::{ServerError, ServerRecord};

use crate::mysql::central::fail;
use crate::mysql::engine::ensure_mysql;
use crate::mysql::row::TenantRow;
use crate::mysql::servers::{confirm, registry, server_config};
use crate::mysql::settings::MysqlSettings;
use crate::mysql::user::detached;

use super::endpoint::{ServerEndpoint, admin_endpoint, ensure_same_server};

/// A server the admin steps may use.
pub(super) struct AdminTarget {
    pub(super) endpoint: ServerEndpoint,
    /// The connection of a registered server; `None` for the admin connection.
    registered: Option<Box<(ConnectionConfig, ServerRecord)>>,
    /// The engine of a registered server.
    engine: Option<ConnectionEngine>,
}

impl AdminTarget {
    /// The registry address, when the target is a registered server.
    pub(super) fn registered_address(&self) -> Option<String> {
        self.registered.as_ref().map(|_| self.endpoint.to_string())
    }

    /// A new connection outside every open transaction.
    pub(super) fn connect(&self, settings: &MysqlSettings) -> BackendResult<Connection> {
        match &self.registered {
            None => detached(&settings.admin_connection),
            Some(server) => db::manager()
                .connect(server.0.clone())
                .map_err(|e| fail("opening the server's admin connection failed", e)),
        }
    }

    /// Call on every connection [`connect`](Self::connect) opened, before its first statement.
    pub(super) async fn confirm(&self, admin: &Connection) -> BackendResult<()> {
        match &self.registered {
            None => Ok(()),
            Some(server) => confirm(admin, &server.1)
                .await
                .map_err(|e| BackendError::new(format!("refusing: {e}"))),
        }
    }
}

/// The target for a tenant stored on `server` (`host[:port]`).
pub(super) async fn admin_target(
    settings: &MysqlSettings,
    server: &str,
) -> BackendResult<AdminTarget> {
    let admin = admin_endpoint(settings)?;
    let Err(refusal) = ensure_same_server(&admin, server) else {
        return Ok(AdminTarget {
            endpoint: admin,
            registered: None,
            engine: None,
        });
    };
    let Some(endpoint) = ServerEndpoint::parse(server) else {
        return Err(refusal);
    };
    let refused = |e: ServerError| BackendError::new(format!("refusing: {e}"));
    match registry(settings).usable(&endpoint.to_string()).await {
        Ok(Some(record)) => {
            let config = server_config(settings, &record).map_err(refused)?;
            // Tenant connections this process opens there (login checks, migrations) verify too.
            require_verified_tls(&record.address, &record.ca_file)
                .map_err(|e| fail("refusing", e))?;
            Ok(AdminTarget {
                engine: Some(record.engine.engine()),
                endpoint,
                registered: Some(Box::new((config, record))),
            })
        }
        Ok(None) => Err(BackendError::new(format!(
            "{refusal}, or add and trust it with `tenancy:server-add` and `tenancy:server-trust`"
        ))),
        Err(ServerError::Store) => Err(BackendError::new(format!(
            "{refusal} (the server registry could not be read)"
        ))),
        Err(e) => Err(refused(e)),
    }
}

/// The engine of the registry entry at `endpoint`, or `None` when there is none or the registry
/// cannot be read. Asked for the admin connection's own server too, which [`admin_target`] does
/// not look up.
pub(super) async fn registered_engine(
    settings: &MysqlSettings,
    endpoint: &ServerEndpoint,
) -> Option<ConnectionEngine> {
    let address = endpoint.to_string();
    let servers = registry(settings).list().await.ok()?;
    servers
        .into_iter()
        .find(|server| server.address == address)
        .map(|server| server.engine.engine())
}

/// Refuses a tenant stored on another engine than the registered server it lives on.
fn same_engine(
    stored: Option<ConnectionEngine>,
    server: Option<ConnectionEngine>,
) -> BackendResult<()> {
    match (stored, server) {
        (Some(stored), Some(server)) if stored != server => Err(BackendError::new(format!(
            "refusing: the tenant's database is on `{stored}`, and its server is registered for \
             `{server}`"
        ))),
        _ => Ok(()),
    }
}

/// The target for the server a stored row lives on. Every admin statement for an existing tenant
/// goes through here.
pub(super) async fn target_of(
    settings: &MysqlSettings,
    row: &TenantRow,
) -> BackendResult<AdminTarget> {
    let stored = row.engine().map_err(|e| fail("refusing", e))?;
    ensure_mysql(stored).await?;
    let server = row.server(settings).map_err(|e| fail("refusing", e))?;
    let target = admin_target(settings, &server).await?;
    same_engine(stored, target.engine)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every stored engine with every registered server engine.
    #[test]
    fn a_tenant_and_its_registered_server_agree_on_the_engine() {
        let stored = std::iter::once(None).chain(ConnectionEngine::ALL.iter().copied().map(Some));
        for stored in stored {
            for server in [
                None,
                Some(ConnectionEngine::MySql),
                Some(ConnectionEngine::MariaDb),
            ] {
                let agree = stored.is_none() || server.is_none() || stored == server;
                assert_eq!(
                    same_engine(stored, server).is_ok(),
                    agree,
                    "{stored:?} {server:?}"
                );
            }
        }
    }
}
