//! Which tenants are PostgreSQL ones.

use crate::backend::{BackendError, BackendResult};
use crate::middleware::registered_engines;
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
