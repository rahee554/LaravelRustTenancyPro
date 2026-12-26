//! The two connections of a transfer. Each is opened for one transfer and closed after it.

#[cfg(feature = "sqlite")]
use std::time::Duration;

use laravel::config::database::ConnectionConfig;
#[cfg(feature = "sqlite")]
use laravel::config::database::Source as Place;
use laravel::db::{self, AssertSqlSafe, Connection, Transaction};

use super::error::{TransferResult, failed, refused};
use super::family::is_mysql;
use super::quote::quote;
use crate::pool::ConnectionEngine;

/// UTC, ISO dates and no time limit: a server that ends the transaction ends the lock with it.
const POSTGRES: &str = "SELECT pg_catalog.count(pg_catalog.set_config(name, CASE name \
     WHEN 'DateStyle' THEN 'ISO, YMD' WHEN 'TimeZone' THEN 'UTC' WHEN 'lock_timeout' THEN '30s' \
     ELSE '0' END, false)) FROM pg_catalog.pg_settings WHERE name IN ('DateStyle', 'TimeZone', \
     'lock_timeout', 'statement_timeout', 'idle_in_transaction_session_timeout', \
     'transaction_timeout')";

/// Strict, so MySQL refuses what it would otherwise change, and id 0 stays 0. The framework sets
/// the time zone to UTC.
const MYSQL: &str = "SET SESSION sql_mode = 'STRICT_ALL_TABLES,NO_ZERO_DATE,NO_ZERO_IN_DATE,\
     ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_VALUE_ON_ZERO,NO_ENGINE_SUBSTITUTION', \
     foreign_key_checks = 0, wait_timeout = 28800, net_write_timeout = 3600, \
     net_read_timeout = 3600 /*!80000 , information_schema_stats_expiry = 0 */";
/// A source may hold zero dates; the reader's mode must not matter.
const MYSQL_SOURCE: &str = "SET SESSION sql_mode = 'ALLOW_INVALID_DATES', wait_timeout = 28800, \
     net_write_timeout = 3600, net_read_timeout = 3600, innodb_lock_wait_timeout = 30, \
     lock_wait_timeout = 30 /*!80000 , information_schema_stats_expiry = 0 */";
const MYSQL_REPEATABLE: &str = "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ";

/// How the source is held while it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// One moment of a database that others keep writing to (`tenant:copy`, a dry run).
    Snapshot,
    /// Nobody writes until the transaction ends (`tenant:convert`).
    Locked,
}

/// An open transaction and the connection it is on.
pub(crate) struct Session {
    pub(crate) engine: ConnectionEngine,
    pub(crate) hold: Hold,
    connection: Connection,
    pub(crate) tx: Transaction<'static>,
}

/// One connection that lives as long as the transfer needs it.
fn lasting(mut config: ConnectionConfig) -> ConnectionConfig {
    config.max_lifetime = None;
    config.idle_timeout = None;
    config.max_connections(1)
}

#[cfg(feature = "sqlite")]
fn sqlite(mut config: ConnectionConfig, read_only: bool) -> ConnectionConfig {
    if let Place::Sqlite(options) = config.source {
        let mut options = options.foreign_keys(false).read_only(read_only);
        options.busy_timeout = laravel::time::ExactDuration::from(Duration::from_secs(30));
        config.source = Place::Sqlite(options);
    }
    config
}

/// No database driver reads a file without feature `sqlite`, and no engine of the application is one.
#[cfg(not(feature = "sqlite"))]
fn sqlite(config: ConnectionConfig, _: bool) -> ConnectionConfig {
    config
}

fn connect(config: ConnectionConfig) -> TransferResult<Connection> {
    db::manager()
        .connect(config)
        .map_err(failed("opening the tenant database"))
}

impl Session {
    /// Opens the source. `tables` are the tables a [`Hold::Locked`] PostgreSQL source locks; they
    /// are locked before the first read, which fixes what the transaction sees.
    pub(crate) async fn source(
        engine: ConnectionEngine,
        config: ConnectionConfig,
        hold: Hold,
        tables: &[String],
    ) -> TransferResult<Self> {
        let config = lasting(config);
        let config = match engine {
            ConnectionEngine::Sqlite => sqlite(config, hold == Hold::Snapshot),
            ConnectionEngine::Postgres => config.initialize(POSTGRES),
            _ => config.initialize(MYSQL_SOURCE).initialize(MYSQL_REPEATABLE),
        };
        let connection = connect(config)?;
        // On SQLite this takes the write lock, unless the file is opened read only.
        let mut tx = connection
            .begin()
            .await
            .map_err(failed("opening or locking the source database"))?;
        if engine == ConnectionEngine::Postgres {
            tx.query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .unprepared()
                .await
                .map_err(failed("opening the source database"))?;
            if hold == Hold::Locked && !tables.is_empty() {
                let names = tables
                    .iter()
                    .map(|table| quote(engine, table))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|problem| refused(problem.to_string()))?;
                let lock = format!("LOCK TABLE {} IN SHARE MODE", names.join(", "));
                tx.query(AssertSqlSafe(lock))
                    .unprepared()
                    .await
                    .map_err(failed("locking the tenant's tables"))?;
            }
        }
        Ok(Self {
            engine,
            hold,
            connection,
            tx,
        })
    }

    /// Opens the new database for writing, with no foreign key checks.
    pub(crate) async fn target(
        engine: ConnectionEngine,
        config: ConnectionConfig,
    ) -> TransferResult<Self> {
        let config = lasting(config);
        let config = match engine {
            ConnectionEngine::Sqlite => sqlite(config, false),
            ConnectionEngine::Postgres => config.initialize(POSTGRES),
            _ => config.initialize(MYSQL),
        };
        let connection = connect(config)?;
        let tx = connection
            .begin()
            .await
            .map_err(failed("opening the new database"))?;
        Ok(Self {
            engine,
            hold: Hold::Snapshot,
            connection,
            tx,
        })
    }

    /// Whether reads must take MySQL's shared row locks.
    pub(crate) fn locks_rows(&self) -> bool {
        self.hold == Hold::Locked && is_mysql(self.engine)
    }

    /// Commits, and goes on in a new transaction.
    pub(crate) async fn commit(self) -> TransferResult<Self> {
        self.tx
            .commit()
            .await
            .map_err(failed("saving the copied rows"))?;
        let tx = self
            .connection
            .begin()
            .await
            .map_err(failed("opening the new database"))?;
        Ok(Self {
            engine: self.engine,
            hold: self.hold,
            connection: self.connection,
            tx,
        })
    }

    /// Commits and closes.
    pub(crate) async fn finish(self) -> TransferResult {
        let done = self.tx.commit().await;
        self.connection.close().await;
        done.map_err(failed("saving the copied rows"))
    }

    /// Ends the transaction, which wrote nothing that is kept, and closes the connection.
    pub(crate) async fn close(self) {
        let _ = self.tx.rollback().await;
        self.connection.close().await;
    }
}

/// Runs statements that MySQL does not run in a transaction.
pub(crate) async fn run_ddl(config: ConnectionConfig, statements: Vec<String>) -> TransferResult {
    if statements.is_empty() {
        return Ok(());
    }
    let connection = connect(lasting(config))?;
    let mut done = Ok(());
    for statement in statements {
        done = connection
            .query(AssertSqlSafe(statement))
            .statement()
            .await
            .map(|_| ())
            .map_err(failed("setting the next ids"));
        if done.is_err() {
            break;
        }
    }
    connection.close().await;
    done
}
