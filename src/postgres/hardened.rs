//! A connection for the administrator's own statements with `search_path = pg_catalog`, so no
//! function or operator planted in a schema that others may write to answers for them. The
//! statements also name `pg_catalog` themselves: a connection pooler can lose a session setting.
//!
//! Connections that create a tenant's objects (grants, migrations) do not use this: they need the
//! tenant's schema on the path.

use laravel::config::database::ConnectionConfig;
use laravel::db;

use crate::backend::{BackendError, BackendResult};

pub(crate) const SEARCH_PATH: &str = "SET search_path = pg_catalog";

/// `config` with the search path set on every new physical connection.
pub(crate) fn hardened(config: ConnectionConfig) -> ConnectionConfig {
    config.initialize(SEARCH_PATH)
}

/// The name under which the hardened copy of connection `name` is registered, on first use.
pub(crate) fn admin_connection(name: &str) -> BackendResult<String> {
    let copy = format!("{name}::tenancy_pro_admin");
    let manager = db::manager();
    if manager.configuration(&copy).is_err() {
        let config = manager
            .configuration(name)
            .map_err(|_| BackendError::new("the admin connection is unavailable"))?;
        manager.add_connection(copy.clone(), hardened(config));
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_new_connection_gets_the_path() {
        let config = hardened(ConnectionConfig::new("postgres://admin@localhost/postgres"));
        assert_eq!(config.init_sql.len(), 1);
    }
}
