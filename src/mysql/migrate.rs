//! Runs a migration set on one target under a per-target advisory lock.
//!
//! The lock is the concurrency contract of [`TenancyBackend::apply_migrations`]: the caller computed
//! its pending list before calling, so two runs can overlap. Under the lock the migrator reads the
//! recorded names again and runs only what is still missing, in one batch, recording each
//! migration after it succeeds. A migration that fails stops the run; earlier ones stay recorded.
//!
//! [`TenancyBackend::apply_migrations`]: crate::TenancyBackend::apply_migrations

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Migrations};
use laravel_database::db::migrations::Migrator;

use crate::backend::{BackendError, BackendResult};
use crate::plan::Target;

use super::central::fail;
use super::sql::migration_lock_name;
use super::targets::{LOCK_WAIT, names};

/// Refuses a request that names a migration the target's set does not contain, so a caller can
/// never make the backend run something outside the target's own registry (D-005).
pub(super) fn check_requested(expected: &[String], requested: &[String]) -> BackendResult<()> {
    if requested.iter().all(|name| expected.contains(name)) {
        Ok(())
    } else {
        Err(BackendError::new(
            "refusing: a requested migration is not in this target's migration set",
        ))
    }
}

/// Runs the pending migrations of `set` on the database `config` points at.
///
/// Two separate connections are opened from `config`: one holds the advisory lock inside a
/// transaction (that pins one physical connection for the whole run) and one runs the migrations.
/// `config` needs room for the second pool; [`MysqlBackend`](super::MysqlBackend) passes at least 2.
pub(super) async fn run_locked(
    target: &Target,
    config: ConnectionConfig,
    set: &Migrations,
    requested: &[String],
) -> BackendResult<()> {
    if requested.is_empty() {
        return Ok(());
    }
    check_requested(&names(set), requested)?;

    let manager = db::manager();
    let open = |config: ConnectionConfig| {
        manager
            .connect(config)
            .map_err(|e| fail("opening the database connection failed", e))
    };
    let holder = open(config.clone().max_connections(1))?;
    let worker = open(config)?;

    let outcome = locked(target, &holder, &worker, set).await;
    worker.close().await;
    holder.close().await;
    outcome
}

async fn locked(
    target: &Target,
    holder: &db::Connection,
    worker: &db::Connection,
    set: &Migrations,
) -> BackendResult<()> {
    let name = migration_lock_name(target);
    let mut tx = holder
        .begin()
        .await
        .map_err(|e| fail("taking the migration lock failed", e))?;
    let got = tx
        .query("SELECT GET_LOCK(?, ?)")
        .bind(name.as_str())
        .bind(LOCK_WAIT.as_secs() as i64)
        .scalar::<i64>()
        .await
        .map_err(|e| fail("taking the migration lock failed", e))?;
    if got != Some(1) {
        let _ = tx.rollback().await;
        return Err(BackendError::new(
            "another migration run holds the lock for this target; try again",
        ));
    }

    let ran = Migrator {
        connection: worker.clone(),
        migrations: set,
    }
    .migrate(|_| {})
    .await
    .map(|_| ())
    .map_err(|e| fail("running migrations failed", e));

    // Release explicitly: closing the pool also drops the session lock, but a pooled connection
    // that lives on must not keep it.
    let released = tx
        .query("SELECT RELEASE_LOCK(?)")
        .bind(name.as_str())
        .scalar::<i64>()
        .await;
    let _ = tx.rollback().await;
    match (ran, released) {
        (Err(e), _) => Err(e),
        (Ok(()), Err(e)) => Err(fail("releasing the migration lock failed", e)),
        (Ok(()), Ok(_)) => Ok(()),
    }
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
}
