//! From a stored login to a connection.

use std::time::Duration;

use laravel::config::database::{ConnectionConfig, MySqlOptions};

use super::RootLogin;
#[cfg(feature = "postgres")]
use crate::backend::BackendError;
use crate::backend::BackendResult;
use crate::pool::ConnectionEngine;

/// The connection's settings: exactly the stored ones, nothing of the configured connection. No
/// database is named on MySQL; PostgreSQL needs one, and `postgres` is always there.
///
/// # Errors
///
/// When this program was built without the engine.
pub(super) fn config(login: &RootLogin) -> BackendResult<ConnectionConfig> {
    let mut config = match login.engine {
        ConnectionEngine::Postgres => postgres(login)?,
        engine => {
            let mut options = MySqlOptions::new()
                .host(login.host.as_str())
                .port(login.port)
                .username(login.username.as_str())
                .password(login.password.expose())
                .ssl_mode(login.tls);
            if !login.ca_file.is_empty() {
                options = options.ssl_root_cert(&login.ca_file);
            }
            if engine == ConnectionEngine::MariaDb {
                ConnectionConfig::mariadb(options)
            } else {
                ConnectionConfig::mysql(options)
            }
        }
    };
    config.max_connections = 5;
    // A login that was replaced must not stay connected for long.
    config.idle_timeout = Some(Duration::from_secs(60).into());
    Ok(config)
}

#[cfg(feature = "postgres")]
fn postgres(login: &RootLogin) -> BackendResult<ConnectionConfig> {
    use laravel::config::database::PostgresOptions;
    if login.engine != ConnectionEngine::Postgres {
        return Err(BackendError::new("the login is not for PostgreSQL"));
    }
    let mut options = PostgresOptions::new()
        .host(login.host.as_str())
        .port(login.port)
        .username(login.username.as_str())
        .password(login.password.expose())
        .database("postgres")
        .ssl_mode(login.tls);
    if !login.ca_file.is_empty() {
        options = options.ssl_root_cert(&login.ca_file);
    }
    Ok(ConnectionConfig::postgres(options))
}

#[cfg(not(feature = "postgres"))]
fn postgres(_: &RootLogin) -> BackendResult<ConnectionConfig> {
    Err(crate::backend::BackendError::new(
        "this program was built without PostgreSQL support",
    ))
}

/// The registered connection for privileged work on `family`'s server: that of the stored login,
/// or `configured` when none is stored. `central` is the connection of the central tables.
///
/// The name is made from the stored text, so a replaced login gets a connection of its own, and a
/// command that runs keeps the one it began with.
///
/// # Errors
///
/// When the table cannot be read, or an entry is there and cannot be used. `configured` is never
/// used instead.
#[cfg(any(feature = "mysql", feature = "postgres"))]
pub(crate) async fn admin_connection(
    family: super::Family,
    central: &str,
    configured: &str,
) -> BackendResult<String> {
    use super::{seal, store};
    use crate::backend::BackendError;
    use laravel::db;

    let unread = |_| {
        BackendError::new("refusing: whether a database admin login is stored could not be read")
    };
    let central = db::connection(central).map_err(unread)?;
    let Some(stored) = store::find(&central, family).await.map_err(unread)? else {
        return Ok(configured.to_owned());
    };
    let login = seal::open(family, &stored.payload)?;
    let name = format!(
        "tenancy_pro_root_{}_{}",
        family.key(),
        mark(&stored.payload)
    );
    let manager = db::manager();
    if manager.configuration(&name).is_err() {
        manager.add_connection(name.clone(), config(&login)?);
    }
    Ok(name)
}

/// A short hash of the stored text, which is encrypted: it says nothing about the login.
pub(super) fn mark(payload: &str) -> String {
    use sha2::{Digest as _, Sha256};
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(24);
    for byte in Sha256::digest(payload.as_bytes()).iter().take(12) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use laravel::config::database::Source;

    use super::super::{Family, Fields};
    use super::*;
    use crate::secret::Secret;

    fn login(family: Family, engine: ConnectionEngine) -> RootLogin {
        let fields = Fields {
            host: "db.internal",
            port: 3307,
            username: "root-user-x",
            password: Secret::new("hunter2"),
            tls: "verify-full",
            ca_file: "/ca.pem",
        };
        RootLogin::new(family, engine, fields).unwrap()
    }

    #[test]
    fn the_stored_engine_decides_the_driver_and_debug_hides_the_login() {
        let mysql = config(&login(Family::MySql, ConnectionEngine::MySql)).unwrap();
        assert!(matches!(&mysql.source, Source::MySql(o) if o.database.is_none()));
        let maria = config(&login(Family::MySql, ConnectionEngine::MariaDb)).unwrap();
        assert!(matches!(&maria.source, Source::MariaDb(o) if o.port == 3307));
        assert!(!format!("{maria:?}").contains("hunter2"));
    }

    #[test]
    fn a_replaced_login_has_another_name() {
        assert_eq!(mark("a").len(), 24);
        assert_ne!(mark("a"), mark("b"));
    }
}
