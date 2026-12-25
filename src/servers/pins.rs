//! The registered servers this process has met, and what a tenant connection to one is pinned to.
//!
//! The tenant loader and the admin steps read the registry and [`require`] the server; from then on
//! every tenant configuration for that address verifies the certificate and host name against the
//! server's certificate authority file ([`ca_for`]), and every use of a tenant connection there asks
//! the registry again ([`current`]).

use std::collections::BTreeMap;
use std::sync::{PoisonError, RwLock};

use laravel::db::Connection;

use super::{ServerError, ServerRecord, ServerRegistry};
use crate::database::endpoint::{join_host_port, split_endpoint};
use crate::pool::ConnectionEngine;
use crate::tenant::TenantDatabase;

struct Known {
    ca_file: String,
    registry: ServerRegistry,
}

/// By lower-cased host and port. Entries are only ever added or replaced, so a connection never
/// loses the requirement.
static KNOWN: RwLock<BTreeMap<(String, u16), Known>> = RwLock::new(BTreeMap::new());

fn invalid() -> ServerError {
    ServerError::Invalid("the tenant's database host")
}

/// From now on every MySQL and MariaDB tenant configuration for `server` (`host[:port]`) verifies
/// the certificate and host name against the CA file of `record`, an entry of `registry`.
#[cfg_attr(not(feature = "mysql"), allow(dead_code))]
pub(crate) fn require(
    server: &str,
    record: &ServerRecord,
    registry: &ServerRegistry,
) -> Result<(), ServerError> {
    let (host, port) = split_endpoint(server).map_err(|_| invalid())?;
    let known = Known {
        ca_file: record.ca_file.clone(),
        registry: registry.clone(),
    };
    KNOWN
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((host.to_ascii_lowercase(), port), known);
    Ok(())
}

/// The CA file a connection to this server must verify against.
pub(crate) fn ca_for(host: &str, port: u16) -> Option<String> {
    KNOWN
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&(host.to_ascii_lowercase(), port))
        .map(|known| known.ca_file.clone())
}

/// What a tenant connection to a registered server is bound to.
#[derive(Clone)]
pub(crate) struct Pin {
    record: ServerRecord,
    registry: ServerRegistry,
    key: String,
}

impl Pin {
    /// Two pins with the same text let the same connection pass
    /// ([`ConnectionSink::pin`](crate::pool::ConnectionSink::pin)).
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Refuses unless `connection` reaches the server that was trusted.
    pub(crate) async fn confirm(&self, connection: &Connection) -> Result<(), ServerError> {
        self.registry.confirm(connection, &self.record).await
    }
}

/// The pin of a tenant's server as the registry has it now; `None` for a server that this process
/// has not met as a registered one, which costs no query.
///
/// # Errors
///
/// The server is not registered or not trusted any more, a record was changed, or the registry
/// cannot be read.
pub(crate) async fn current(database: &TenantDatabase) -> Result<Option<Pin>, ServerError> {
    if matches!(
        database.engine,
        Some(ConnectionEngine::Sqlite | ConnectionEngine::Postgres)
    ) {
        return Ok(None);
    }
    // A host that does not parse is refused when the connection is configured.
    let Ok((host, port)) = split_endpoint(&database.host) else {
        return Ok(None);
    };
    let host = host.to_ascii_lowercase();
    let registry = {
        let known = KNOWN.read().unwrap_or_else(PoisonError::into_inner);
        match known.get(&(host.clone(), port)) {
            Some(known) => known.registry.clone(),
            None => return Ok(None),
        }
    };
    let address = join_host_port(&host, port).map_err(|_| invalid())?;
    let Some(record) = registry.pinned(&address).await? else {
        return Err(ServerError::Unknown(address));
    };
    require(&database.host, &record, &registry)?;
    let trusted = record.fingerprint.as_deref().unwrap_or_default();
    let key = format!("{trusted} {}", record.ca_file);
    Ok(Some(Pin {
        record,
        registry,
        key,
    }))
}

#[cfg(test)]
mod tests;
