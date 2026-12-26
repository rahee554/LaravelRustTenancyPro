//! Where a tenant's database is: the columns of its `tenants` row that say so.

use std::fmt;

use laravel::db::Values;

use crate::backend::{BackendError, BackendResult};
use crate::pool::ConnectionEngine;
use crate::tenant::DatabaseName;

/// The columns as they are stored. The password is among them, so `Debug` prints the engine and
/// the name only. It is kept in `tenant_moves` as it is in `tenants` (ADR-0004, section 7), and
/// only while the database it opens is kept.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) engine: Option<String>,
    pub(crate) database: Option<String>,
    pub(crate) host: Option<String>,
    pub(crate) port: Option<i64>,
    pub(crate) username: Option<String>,
    pub(crate) password: Option<String>,
    pub(crate) user_host: Option<String>,
}

impl fmt::Debug for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Place")
            .field("engine", &self.engine)
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

/// What a query returns for a place.
pub(super) type PlaceRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// The columns of `tenants`, in the order of [`PlaceRow`].
pub(super) const IN_TENANTS: [&str; 7] = [
    "db_engine",
    "database",
    "db_host",
    "db_port",
    "db_username",
    "db_password",
    "db_user_host",
];
pub(super) const OLD: [&str; 7] = [
    "old_engine",
    "old_database",
    "old_host",
    "old_port",
    "old_username",
    "old_password",
    "old_user_host",
];
pub(super) const NEW: [&str; 7] = [
    "new_engine",
    "new_database",
    "new_host",
    "new_port",
    "new_username",
    "new_password",
    "new_user_host",
];

impl From<PlaceRow> for Place {
    fn from(row: PlaceRow) -> Self {
        let (engine, database, host, port, username, password, user_host) = row;
        Self {
            engine,
            database,
            host,
            port,
            username,
            password,
            user_host,
        }
    }
}

impl Place {
    /// `values` with this place in the columns `names`.
    pub(super) fn write(&self, values: Values, names: [&'static str; 7]) -> Values {
        let [engine, database, host, port, username, password, user_host] = names;
        values
            .set(engine, self.engine.clone())
            .set(database, self.database.clone())
            .set(host, self.host.clone())
            .set(port, self.port)
            .set(username, self.username.clone())
            .set(password, self.password.clone())
            .set(user_host, self.user_host.clone())
    }

    /// The database's name; a row without one, or with one that is not allowed, is refused.
    pub(crate) fn name(&self) -> BackendResult<DatabaseName> {
        self.database
            .as_deref()
            .and_then(|name| DatabaseName::new(name).ok())
            .ok_or_else(|| BackendError::new("refusing: the stored database name is not usable"))
    }

    /// The stored engine, or `default` when the row names none.
    pub(crate) fn engine_or(&self, default: ConnectionEngine) -> BackendResult<ConnectionEngine> {
        match &self.engine {
            None => Ok(default),
            Some(text) => text
                .parse()
                .map_err(|_| BackendError::new("refusing: the stored database engine is unknown")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_printed_without_its_login() {
        let place = Place {
            engine: Some("mysql".into()),
            database: Some("tenant_a".into()),
            host: Some("db.internal".into()),
            username: Some("someone".into()),
            password: Some("hunter2".into()),
            ..Place::default()
        };
        let text = format!("{place:?}");
        assert!(text.contains("tenant_a"), "{text}");
        for hidden in ["hunter2", "someone", "db.internal"] {
            assert!(!text.contains(hidden), "{text}");
        }
    }

    #[test]
    fn a_missing_name_and_an_unknown_engine_are_refused() {
        assert!(Place::default().name().is_err());
        let bad = Place {
            engine: Some("oracle".into()),
            database: Some("a b; DROP".into()),
            ..Place::default()
        };
        assert!(bad.name().is_err());
        assert!(bad.engine_or(ConnectionEngine::MySql).is_err());
        let default = Place::default().engine_or(ConnectionEngine::Sqlite);
        assert_eq!(default.unwrap(), ConnectionEngine::Sqlite);
    }
}
