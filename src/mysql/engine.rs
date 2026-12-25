//! Keeps the MySQL backend away from tenants on another engine (ADR-0012).
//!
//! The backend migrates, creates and drops databases on MySQL and MariaDB servers only. A tenant
//! that is on SQLite or PostgreSQL, by its own record or because that is the application's default
//! engine, is refused before a connection is opened or a statement is sent.

use crate::backend::{BackendError, BackendResult};
use crate::middleware::{EngineError, registered_engines};
use crate::pool::ConnectionEngine;

use super::central::fail;

/// Refuses unless the tenant's database is on MySQL or MariaDB. `stored` is the engine in its
/// record; without one the application's default engine counts. When the application registered no
/// engine either, the tenant is on this backend's own server, as before engines were stored.
pub(super) async fn ensure_mysql(stored: Option<ConnectionEngine>) -> BackendResult<()> {
    let engine = match stored {
        Some(engine) => Some(engine),
        None => registered_engines()
            .await
            .map_err(|e| fail("refusing", e))?
            .map(|engines| engines.default_engine().kind()),
    };
    match engine {
        Some(engine) if !engine.is_mysql_family() => Err(BackendError::new(format!(
            "refusing: the tenant's database is on `{engine}`, and the MySQL backend works on \
             mysql and mariadb databases only"
        ))),
        _ => Ok(()),
    }
}

/// [`ensure_mysql`] for a tenant about to be stored, on the engine `server` of the registered
/// server it is placed on (`None`: the application's default). Also refuses an engine the
/// application has not configured, so no tenant is stored that it could not open.
pub(super) async fn ensure_placeable(server: Option<ConnectionEngine>) -> BackendResult<()> {
    ensure_mysql(server).await?;
    let Some(engine) = server else {
        return Ok(());
    };
    match registered_engines()
        .await
        .map_err(|e| fail("refusing", e))?
    {
        Some(engines) if engines.get(engine).is_none() => {
            Err(fail("refusing", EngineError::NotConfigured(engine)))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
