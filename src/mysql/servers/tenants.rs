//! Tenant connections to a registered server: verified TLS against the record's CA file, or
//! refused. The default server is the application's own configuration and is left as it is; so is a
//! host that is not registered.

use crate::backend::{BackendError, BackendResult};
use crate::database::endpoint::{join_host_port, split_endpoint};
use crate::pool::ConnectionEngine;
use crate::servers::pins;
use crate::tenant::TenantDatabase;

use super::super::settings::MysqlSettings;
use super::registry;

/// `host[:port]` in the registry's spelling.
fn address(raw: &str) -> Option<String> {
    let (host, port) = split_endpoint(raw).ok()?;
    join_host_port(&host.to_ascii_lowercase(), port).ok()
}

/// Call before a connection to `database` is configured. When its server is registered, every
/// later configuration for it in this process requires the certificate to verify. Returns whether
/// it is registered.
///
/// # Errors
///
/// The registry cannot be read, a record was changed, or the server is not trusted.
pub(in crate::mysql) async fn verify_tenant(
    settings: &MysqlSettings,
    database: &TenantDatabase,
) -> BackendResult<bool> {
    if matches!(
        database.engine,
        Some(ConnectionEngine::Sqlite | ConnectionEngine::Postgres)
    ) {
        return Ok(false);
    }
    // A host that does not parse is refused when the connection is configured.
    let Some(server) = address(&database.host) else {
        return Ok(false);
    };
    if address(&settings.server.host).as_ref() == Some(&server) {
        return Ok(false);
    }
    let registry = registry(settings);
    let found = registry
        .pinned(&server)
        .await
        .map_err(|e| BackendError::new(format!("refusing: {e}")))?;
    let Some(record) = found else {
        return Ok(false);
    };
    pins::require(&database.host, &record, &registry)
        .map_err(|e| BackendError::new(format!("refusing: {e}")))?;
    Ok(true)
}
