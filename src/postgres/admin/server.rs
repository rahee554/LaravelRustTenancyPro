//! The administrator's connections to the PostgreSQL server and the per-database lock. Every error
//! text is fixed: the driver's may hold a login.

use laravel::config::database::{ConnectionConfig, Source};
use laravel::db::{self, Connection, Driver, Transaction};

use super::PostgresAdminSettings;
use super::rows::Stored;
use crate::backend::{BackendError, BackendResult};
use crate::database::endpoint::host_with_port;
use crate::postgres::hardened::{self, hardened};
use crate::postgres::manager::PostgresDatabaseManager;
use crate::postgres::split_pg_endpoint;

/// One lock per tenant database, held by the server, so it holds across application servers. It
/// ends with its transaction, also when the process dies.
const LOCK: &str = "SELECT pg_catalog.pg_try_advisory_xact_lock(\
     pg_catalog.hashtextextended($1::text, 0))::int::bigint";

/// A transaction that only holds a lock sits idle for as long as the work takes.
pub(super) const NO_IDLE_LIMIT: &str = "SET LOCAL idle_in_transaction_session_timeout = 0";

/// The same for `transaction_timeout`, which only newer servers (17) have.
pub(super) const NO_TRANSACTION_LIMIT: &str = "SELECT pg_catalog.set_config(name, '0', true) \
     FROM pg_catalog.pg_settings WHERE name = 'transaction_timeout'";

/// The server the admin connection writes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Endpoint {
    pub(super) host: String,
    pub(super) port: u16,
}

impl Endpoint {
    /// Whether a tenant stored or asked for on `host` (and `port`) is on this server. Hosts are
    /// compared as written: a false refusal is safe, a false match is not.
    pub(super) fn serves(&self, host: &str, port: Option<i64>) -> bool {
        let Ok((bare, written)) = split_pg_endpoint(host) else {
            return false;
        };
        let port = match port {
            Some(port) => u16::try_from(port).ok(),
            None => Some(written),
        };
        bare.eq_ignore_ascii_case(&self.host) && port == Some(self.port)
    }

    /// `host:port`, as the tenant row stores it.
    pub(super) fn stored(&self) -> BackendResult<String> {
        host_with_port(&self.host, self.port).map_err(|_| unusable())
    }

    /// Refuses a row that names another server, or none.
    pub(super) fn require(&self, row: &Stored) -> BackendResult<()> {
        match &row.host {
            Some(host) if self.serves(host, row.port) => Ok(()),
            _ => Err(BackendError::new(
                "refusing: the tenant's database server is not the admin connection's server",
            )),
        }
    }
}

fn unusable() -> BackendError {
    BackendError::new(
        "refusing: the admin connection needs typed PostgreSQL options with one TCP host and port \
         (not a URL, a socket or separate write hosts)",
    )
}

fn config(settings: &PostgresAdminSettings) -> BackendResult<ConnectionConfig> {
    db::manager()
        .configuration(&settings.admin_connection)
        .map_err(|_| BackendError::new("the admin connection is unavailable"))
}

/// The server of the admin connection.
pub(super) fn endpoint(settings: &PostgresAdminSettings) -> BackendResult<Endpoint> {
    let config = config(settings)?;
    if config.write.is_some() {
        return Err(unusable());
    }
    let Source::Postgres(options) = config.source else {
        return Err(unusable());
    };
    if options.host.is_empty() || options.host.starts_with('/') {
        return Err(unusable());
    }
    Ok(Endpoint {
        host: options.host.clone(),
        port: options.port,
    })
}

/// The server admin connection, outside any transaction, with `pg_catalog` alone on its path.
pub(super) fn server(settings: &PostgresAdminSettings) -> BackendResult<Connection> {
    let admin = db::connection(&hardened::admin_connection(&settings.admin_connection)?)
        .map_err(|_| BackendError::new("the admin connection is unavailable"))?;
    if admin.driver() != Driver::Postgres {
        return Err(unusable());
    }
    Ok(admin.outside_transaction())
}

/// The admin connection's configuration, pointed at `database`.
pub(super) fn config_for(
    settings: &PostgresAdminSettings,
    database: &str,
) -> BackendResult<ConnectionConfig> {
    let mut config = config(settings)?;
    let Source::Postgres(options) = config.source else {
        return Err(unusable());
    };
    config.source = Source::Postgres(options.database(database));
    Ok(config)
}

/// A new connection to `database` with the admin login. Close it after use.
pub(super) fn inside(
    settings: &PostgresAdminSettings,
    database: &str,
) -> BackendResult<Connection> {
    db::manager()
        .connect(config_for(settings, database)?)
        .map_err(|_| BackendError::new("opening the tenant database as admin failed"))
}

pub(super) fn manager(settings: &PostgresAdminSettings) -> BackendResult<PostgresDatabaseManager> {
    PostgresDatabaseManager::from_connection(
        &hardened::admin_connection(&settings.admin_connection)?,
        settings.database_prefix.clone(),
    )
    .map_err(|_| {
        BackendError::new(
            "the admin connection or the database prefix cannot be used for PostgreSQL",
        )
    })
}

/// A held lock on one tenant database.
pub(super) struct Lock {
    holder: Connection,
    transaction: Transaction<'static>,
}

impl Lock {
    /// Takes the lock or refuses at once.
    pub(super) async fn take(
        settings: &PostgresAdminSettings,
        database: &str,
    ) -> BackendResult<Self> {
        let failed = || BackendError::new("taking the tenant's lock failed");
        let holder = db::manager()
            .connect(hardened(config(settings)?.max_connections(1)))
            .map_err(|_| failed())?;
        let mut transaction = holder.begin().await.map_err(|_| failed())?;
        for unlimited in [NO_IDLE_LIMIT, NO_TRANSACTION_LIMIT] {
            transaction
                .query(unlimited)
                .unprepared()
                .await
                .map_err(|_| failed())?;
        }
        let got = transaction
            .query(LOCK)
            .bind(format!("laravel-rust-tenancy-pro:{database}"))
            .scalar::<i64>()
            .await
            .map_err(|_| failed())?;
        if got != Some(1) {
            let _ = transaction.rollback().await;
            holder.close().await;
            return Err(BackendError::new(
                "another run is working on this tenant database; try again",
            ));
        }
        Ok(Self {
            holder,
            transaction,
        })
    }

    /// Whether the lock's session still answers. When it does not, the server has let the lock
    /// go and another run may hold it.
    pub(super) async fn held(&mut self) -> bool {
        let answer = self.transaction.query("SELECT 1::bigint").scalar::<i64>();
        matches!(answer.await, Ok(Some(1)))
    }

    pub(super) async fn release(self) {
        let _ = self.transaction.rollback().await;
        self.holder.close().await;
    }
}

/// Keeps the server from ending the central transaction that holds a tenant's row while a
/// database or role is dropped. Call it inside that transaction.
pub(super) async fn keep_idle(central: &Connection) -> laravel::Result<()> {
    if central.driver() == Driver::Postgres {
        for unlimited in [NO_IDLE_LIMIT, NO_TRANSACTION_LIMIT] {
            central.query(unlimited).unprepared().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_admin_server_serves_a_tenant() {
        let admin = Endpoint {
            host: "db.internal".into(),
            port: 5432,
        };
        assert!(admin.serves("DB.internal", None));
        assert!(admin.serves("db.internal:5432", None));
        assert!(admin.serves("db.internal", Some(5432)));
        for (host, port) in [
            ("db.internal:5433", None),
            ("db.internal", Some(5433)),
            ("db.internal", Some(0)),
            ("other", None),
            ("", None),
        ] {
            assert!(!admin.serves(host, port), "{host} {port:?}");
        }
        assert_eq!(admin.stored().unwrap(), "db.internal:5432");
    }

    #[test]
    fn the_lock_names_the_catalog_for_both_functions() {
        assert_eq!(LOCK.matches("pg_catalog.").count(), 2);
        assert!(LOCK.contains("$1"));
    }
}
