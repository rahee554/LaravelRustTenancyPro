//! Which tenants are PostgreSQL ones.

use std::sync::Arc;

use super::PostgresTenantAdmin;
#[cfg(feature = "sqlite")]
use crate::backend::TenancyBackend;
use crate::backend::{BackendError, BackendResult};
#[cfg(feature = "sqlite")]
use crate::middleware::TenantEngine;
use crate::middleware::registered_engines;
use crate::ops::admin::TenantAdmin;
#[cfg(feature = "sqlite")]
use crate::optional::optional;
use crate::pool::ConnectionEngine;

/// The stored engine decides; a tenant that names none is on the application's default.
pub(super) fn is_postgres(stored: Option<&str>, default_is_postgres: bool) -> bool {
    match stored {
        Some(engine) => engine == ConnectionEngine::Postgres.as_str(),
        None => default_is_postgres,
    }
}

/// Whether the application's default tenant engine is PostgreSQL. `false` when it registered none.
pub(super) async fn default_is_postgres() -> BackendResult<bool> {
    let engines = registered_engines()
        .await
        .map_err(|e| BackendError::new(format!("refusing: {e}")))?;
    Ok(engines.is_some_and(|e| e.default_engine().kind() == ConnectionEngine::Postgres))
}

/// Whether tenants on SQLite files are this admin's to pass on to the crate's own SQLite admin. That
/// one works on the default connection. Another stack that says nothing of the engines it serves
/// keeps them.
pub(super) fn has_sqlite(admin: &PostgresTenantAdmin) -> bool {
    use ConnectionEngine::{MariaDb, MySql, Sqlite};
    cfg!(feature = "sqlite")
        && admin.central() == laravel::config().database.default
        && admin
            .other()
            .is_none_or(|o| !o.serves(Sqlite) && (o.serves(MySql) || o.serves(MariaDb)))
}

/// The crate's admin for a tenant whose stored engine is SQLite; `None` when it is another engine
/// or not this admin's.
#[cfg(feature = "sqlite")]
pub(super) async fn sqlite_admin(
    admin: &PostgresTenantAdmin,
    stored: Option<&str>,
) -> BackendResult<Option<Arc<dyn TenantAdmin>>> {
    if stored != Some(ConnectionEngine::Sqlite.as_str()) || !has_sqlite(admin) {
        return Ok(None);
    }
    let engines = registered_engines()
        .await
        .map_err(|e| BackendError::new(format!("refusing: {e}")))?;
    let directory = match engines
        .as_ref()
        .and_then(|e| e.get(ConnectionEngine::Sqlite))
    {
        Some(TenantEngine::Sqlite(directory)) => directory.clone(),
        _ => return Ok(None),
    };
    let backend = optional::<dyn TenancyBackend>()
        .await
        .map_err(|_| BackendError::new("refusing: the tenancy backend cannot be built"))?;
    Ok(backend.map(|backend| {
        Arc::new(crate::sqlite::admin::SqliteTenantAdmin::new(
            directory, backend,
        )) as _
    }))
}

#[cfg(not(feature = "sqlite"))]
pub(super) async fn sqlite_admin(
    _: &PostgresTenantAdmin,
    _: Option<&str>,
) -> BackendResult<Option<Arc<dyn TenantAdmin>>> {
    Ok(None)
}

/// Refuses to create a tenant that the application could not open afterwards.
pub(super) async fn require_postgres_engine() -> BackendResult<()> {
    let engines = registered_engines()
        .await
        .map_err(|e| BackendError::new(format!("refusing: {e}")))?;
    if engines.is_some_and(|e| e.get(ConnectionEngine::Postgres).is_some()) {
        return Ok(());
    }
    Err(BackendError::new(
        "refusing: register the PostgreSQL tenant engine (TenantEngine::postgres) first",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stored_engine_wins_over_the_default() {
        for default in [false, true] {
            assert!(is_postgres(Some("pgsql"), default));
            for other in ["mysql", "mariadb", "sqlite", "PGSQL", ""] {
                assert!(!is_postgres(Some(other), default), "{other}");
            }
            assert_eq!(is_postgres(None, default), default);
        }
    }
}
