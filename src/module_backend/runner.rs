//! Runs a migration set under a lock, so two runs on one database never apply one migration twice.
//!
//! - PostgreSQL: a transaction-level advisory lock. It belongs to one database, so tenants and
//!   applications cannot share it, and a transaction keeps a pooler on one server session. The
//!   holder's session is asked afterwards whether it still has it.
//! - MySQL and MariaDB (the central database): a named lock that includes the database name.
//! - SQLite: one run at a time in this process, and a lock on a file beside the tenant's
//!   database (`<file>.migrate-lock`) keeps other processes of the same machine out.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use laravel::config::database::ConnectionConfig;
#[cfg(feature = "sqlite")]
use laravel::config::database::Source;
use laravel::db::{self, Connection, Driver, Migrations, Transaction};
use laravel_database::db::migrations::{MigrationsInternals as _, Migrator};

use crate::backend::{BackendError, BackendResult};

/// No server-side timeout may end the transaction that only holds the lock.
const PG_NO_LIMIT: &str = "SELECT pg_catalog.count(pg_catalog.set_config(name, '0', true)) \
     FROM pg_catalog.pg_settings \
     WHERE name IN ('idle_in_transaction_session_timeout', 'transaction_timeout')";
const PG_WAIT: &str = "SET LOCAL lock_timeout = '30s'";
const PG_LOCK: &str = "SELECT 1::bigint FROM (SELECT pg_catalog.pg_advisory_xact_lock(\
     pg_catalog.hashtextextended($1::text, 0))) AS locked";
const PG_HELD: &str = "SELECT pg_catalog.count(*) FROM pg_catalog.pg_locks \
     WHERE locktype = 'advisory' AND pid = pg_catalog.pg_backend_pid() AND granted";
const PG_KEY: &str = "laravel-rust-tenancy-pro:migrate";

const MY_LOCK: &str = "SELECT GET_LOCK(CONCAT('tp:', SHA2(DATABASE(), 224)), 30)";
const MY_HELD: &str = "SELECT IS_USED_LOCK(CONCAT('tp:', SHA2(DATABASE(), 224))) = CONNECTION_ID()";
const MY_RELEASE: &str = "SELECT RELEASE_LOCK(CONCAT('tp:', SHA2(DATABASE(), 224)))";

/// The lock file beside a SQLite database that is a file named by typed options.
#[cfg(feature = "sqlite")]
fn lock_path(config: &ConnectionConfig) -> Option<PathBuf> {
    match &config.source {
        Source::Sqlite(options) if !options.in_memory => {
            let mut name = options.filename.clone().into_os_string();
            name.push(".migrate-lock");
            Some(PathBuf::from(name))
        }
        _ => None,
    }
}

#[cfg(not(feature = "sqlite"))]
fn lock_path(_: &ConnectionConfig) -> Option<PathBuf> {
    None
}

/// Holds the file locked until it is dropped. Refuses at once when another process holds it.
fn lock_file(path: &Path) -> BackendResult<File> {
    let file = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(|error| unusable(&error))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(busy()),
        Err(TryLockError::Error(error)) => Err(unusable(&error)),
    }
}

fn unusable(error: &std::io::Error) -> BackendError {
    tracing::error!(%error, "the migration lock file cannot be used");
    BackendError::new("the migration lock file beside the database cannot be used")
}

static SQLITE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Registered migration names, in run order.
pub(crate) fn names(set: &Migrations) -> Vec<String> {
    set.by_name()
        .keys()
        .map(|name| (*name).to_owned())
        .collect()
}

/// Refuses a request that names a migration the target's set does not contain (D-005).
pub(crate) fn check_requested(expected: &[String], requested: &[String]) -> BackendResult<()> {
    if requested.iter().all(|name| expected.contains(name)) {
        Ok(())
    } else {
        Err(BackendError::new(
            "refusing: a requested migration is not in this target's migration set",
        ))
    }
}

fn busy() -> BackendError {
    BackendError::new("taking the migration lock failed; another run may hold it, try again")
}

fn lost() -> BackendError {
    BackendError::new("the migration lock was lost while the migrations ran; check the database")
}

/// Runs what is not yet recorded of `set` on the database of `config`. The lock and the
/// migrations use a connection each.
pub(crate) async fn run_locked(config: ConnectionConfig, set: &Migrations) -> BackendResult<()> {
    let manager = db::manager();
    let open = |config: ConnectionConfig| {
        manager
            .connect(config)
            .map_err(|_| BackendError::new("opening the database connection failed"))
    };
    let file = lock_path(&config);
    let holder = open(config.clone().max_connections(1))?;
    let worker = open(config)?;
    let outcome = locked(&holder, &worker, file.as_deref(), set).await;
    worker.close().await;
    holder.close().await;
    outcome
}

async fn locked(
    holder: &Connection,
    worker: &Connection,
    file: Option<&Path>,
    set: &Migrations,
) -> BackendResult<()> {
    let driver = holder.driver();
    if driver == Driver::Sqlite {
        let _serial = SQLITE.lock().await;
        let _file = file.map(lock_file).transpose()?;
        return migrate(worker, set).await;
    }
    let mut tx = holder.begin().await.map_err(|_| busy())?;
    let out = match driver {
        Driver::Postgres => postgres(&mut tx, worker, set).await,
        Driver::MySql | Driver::MariaDb => mysql(&mut tx, worker, set).await,
        Driver::Sqlite => Err(busy()),
    };
    let _ = tx.rollback().await;
    out
}

async fn one(tx: &mut Transaction<'static>, sql: &'static str) -> Option<i64> {
    tx.query(sql).scalar::<i64>().await.ok().flatten()
}

async fn postgres(
    tx: &mut Transaction<'static>,
    worker: &Connection,
    set: &Migrations,
) -> BackendResult<()> {
    one(tx, PG_NO_LIMIT).await.ok_or_else(busy)?;
    tx.query(PG_WAIT).unprepared().await.map_err(|_| busy())?;
    tx.query(PG_LOCK)
        .bind(PG_KEY)
        .scalar::<i64>()
        .await
        .map_err(|_| busy())?;
    let ran = migrate(worker, set).await;
    let held = one(tx, PG_HELD).await;
    ran?;
    match held {
        Some(count) if count > 0 => Ok(()),
        _ => Err(lost()),
    }
}

async fn mysql(
    tx: &mut Transaction<'static>,
    worker: &Connection,
    set: &Migrations,
) -> BackendResult<()> {
    if one(tx, MY_LOCK).await != Some(1) {
        return Err(busy());
    }
    let ran = migrate(worker, set).await;
    let held = one(tx, MY_HELD).await;
    // A pooled connection that lives on must not keep it.
    let _ = one(tx, MY_RELEASE).await;
    ran?;
    if held == Some(1) { Ok(()) } else { Err(lost()) }
}

/// The error names the migration, not the driver's text, which may hold connection details.
async fn migrate(worker: &Connection, set: &Migrations) -> BackendResult<()> {
    let mut running = String::new();
    Migrator {
        connection: worker.clone(),
        migrations: set,
    }
    .migrate(|name| name.clone_into(&mut running))
    .await
    .map(|_| ())
    .map_err(|_| {
        BackendError::new(format!(
            "running migrations failed (last started: `{running}`)"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn only_migrations_of_the_target_set_may_be_requested() {
        let expected = v(&["a", "b"]);
        assert!(check_requested(&expected, &v(&["a"])).is_ok());
        assert!(check_requested(&expected, &[]).is_ok());
        assert!(check_requested(&expected, &v(&["a", "tenant_only_elsewhere"])).is_err());
    }

    #[test]
    fn a_second_holder_of_the_lock_file_is_refused() {
        let path = std::env::temp_dir().join(format!("tp-migrate-lock-{}", std::process::id()));
        let held = lock_file(&path).unwrap();
        assert!(lock_file(&path).is_err());
        drop(held);
        assert!(lock_file(&path).is_ok());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_locks_are_scoped_to_one_database() {
        assert!(PG_LOCK.contains("pg_advisory_xact_lock"));
        for sql in [PG_NO_LIMIT, PG_LOCK, PG_HELD] {
            assert!(sql.contains("pg_catalog."), "{sql}");
        }
        for sql in [MY_LOCK, MY_HELD, MY_RELEASE] {
            assert!(sql.contains("SHA2(DATABASE(), 224)"), "{sql}");
        }
    }
}
