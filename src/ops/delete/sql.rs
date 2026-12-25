//! [`SqlDeletionSchedule`]: the `tenant_deletions` table on a named central connection.
//!
//! Plain bound SQL that MySQL, MariaDB, PostgreSQL and SQLite all accept. Every statement goes
//! through `db::query!`, which writes each driver's own placeholders: `Connection::query` sends its
//! text as it is, and PostgreSQL refuses `?`
//! (`laravel-rust-database-0.5.0/src/db/connection.rs:311-318`). The table's foreign key
//! removes a tenant's schedule together with its `tenants` row, so a tenant made later under the
//! same id does not inherit it. A row the crate did not write (an id or time that does not check)
//! fails the whole read, so nothing is purged on a guess.

use laravel::db::{self, Connection, Driver, Row, Transaction};

use super::{DeletionSchedule, ScheduledDeletion};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::tenant::TenantId;

/// The central table that holds scheduled deletions.
pub const DELETIONS_TABLE: &str = "tenant_deletions";

/// Scheduled deletions in the central database, through the framework connection named at
/// construction (the central one).
#[derive(Debug, Clone)]
pub struct SqlDeletionSchedule {
    connection: String,
}

impl SqlDeletionSchedule {
    /// Uses the framework connection `connection`, which must reach the central database.
    pub fn new(connection: impl Into<String>) -> Self {
        Self {
            connection: connection.into(),
        }
    }

    fn connection(&self) -> BackendResult<Connection> {
        db::connection(&self.connection)
            .map_err(|e| failed("the central database connection is unavailable", e))
    }
}

/// A database failure. The framework's message holds no credential (bound values, typed options).
fn failed(context: &str, cause: impl std::fmt::Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

fn decode(row: &Row) -> BackendResult<ScheduledDeletion> {
    let read = |e| failed("reading scheduled deletions failed", e);
    let id: String = row.try_get("tenant_id").map_err(read)?;
    let purge_after: i64 = row.try_get("purge_after").map_err(read)?;
    let invalid = || BackendError::new("the scheduled deletions table has an invalid row");
    Ok(ScheduledDeletion {
        id: TenantId::new(&id).map_err(|_| invalid())?,
        purge_after: u64::try_from(purge_after).map_err(|_| invalid())?,
    })
}

/// Unix seconds as the signed column type every dialect has.
fn column(value: u64) -> BackendResult<i64> {
    i64::try_from(value).map_err(|_| BackendError::new("a purge time is out of range"))
}

/// Locks the tenant's row until the transaction ends, as `tenant:drop` does, so a change of the
/// schedule waits for a drop or an activation in progress (or fails with the server's lock timeout)
/// and the caller then reads its result. PostgreSQL's foreign key check alone does not wait for a
/// change of the tenant's status. SQLite has no row locks: there the write itself waits.
async fn lock_tenant(tx: &mut Transaction<'_>, id: &str) -> laravel::Result<()> {
    if tx.driver() != Driver::Sqlite {
        db::query!(tx, "SELECT id FROM tenants WHERE id = {id} FOR UPDATE")
            .select_one()
            .await?;
    }
    Ok(())
}

/// Moves the purge time of `id`. MySQL counts only changed rows, so 0 means no row or a row that
/// already holds this time.
async fn update(tx: &mut Transaction<'_>, id: &str, at: i64) -> laravel::Result<u64> {
    db::query!(
        tx,
        "UPDATE tenant_deletions SET purge_after = {at} WHERE tenant_id = {id}"
    )
    .update()
    .await
}

async fn insert(tx: &mut Transaction<'_>, id: &str, at: i64) -> laravel::Result<()> {
    db::query!(
        tx,
        "INSERT INTO tenant_deletions (tenant_id, purge_after) VALUES ({id}, {at})"
    )
    .insert()
    .await
    .map(|_| ())
}

impl DeletionSchedule for SqlDeletionSchedule {
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        purge_after: u64,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let at = column(purge_after)?;
            let id = id.as_str();
            // Two first schedules of different tenants can deadlock on MySQL's gap locks.
            conn.transaction_with_attempts(3, async |tx| {
                lock_tenant(tx, id).await?;
                if update(tx, id, at).await? > 0 {
                    return Ok(());
                }
                match insert(tx, id, at).await {
                    // MySQL counted no change: the row is there and already holds this time.
                    Err(e) if db::is_unique_violation(&e) => Ok(()),
                    done => done,
                }
            })
            .await
            .map_err(|e| failed("saving the scheduled deletion failed", e))
        })
    }

    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let id = id.as_str();
            conn.transaction(async |tx| {
                lock_tenant(tx, id).await?;
                db::query!(tx, "DELETE FROM tenant_deletions WHERE tenant_id = {id}")
                    .delete()
                    .await?;
                Ok(())
            })
            .await
            .map_err(|e| failed("removing the scheduled deletion failed", e))
        })
    }

    fn due(&self, now: u64) -> BoxFuture<'_, BackendResult<Vec<ScheduledDeletion>>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let now = column(now)?;
            // The writer, so a schedule cancelled a moment ago is not seen as due.
            let rows = db::query!(
                conn,
                "SELECT tenant_id, purge_after FROM tenant_deletions WHERE purge_after <= {now}"
            )
            .use_write_connection()
            .select()
            .await
            .map_err(|e| failed("reading scheduled deletions failed", e))?;
            rows.iter().map(decode).collect()
        })
    }

    fn in_central_table(&self) -> bool {
        true
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use laravel::config::database::{ConnectionConfig, SqliteOptions};
    use laravel::db::AssertSqlSafe;

    use super::*;

    fn app() -> laravel::Application {
        let path = std::env::temp_dir().join(format!("tp_deletions_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&path).create_if_missing(true);
                config
                    .database
                    .connections
                    .insert("central".into(), ConnectionConfig::sqlite(options));
                config.database.default = "central".into();
            })
            .create()
    }

    #[laravel::test]
    async fn schedules_move_become_due_and_cancel_and_a_bad_row_fails_closed() {
        app()
            .scope(async || {
                let conn = laravel::db::connection("central").unwrap();
                for sql in [
                    "CREATE TABLE tenant_deletions (tenant_id VARCHAR(255) NOT NULL PRIMARY KEY, \
                     purge_after BIGINT NOT NULL)",
                ] {
                    conn.query(AssertSqlSafe(sql)).statement().await.unwrap();
                }
                let store = SqlDeletionSchedule::new("central");
                let (a, b) = (TenantId::new("a").unwrap(), TenantId::new("b").unwrap());
                store.schedule(&a, 100).await.unwrap();
                store.schedule(&a, 200).await.unwrap();
                store.schedule(&a, 200).await.unwrap();
                store.schedule(&b, 300).await.unwrap();
                assert!(store.due(199).await.unwrap().is_empty());
                let due = store.due(200).await.unwrap();
                assert_eq!(
                    due,
                    [ScheduledDeletion {
                        id: a.clone(),
                        purge_after: 200
                    }]
                );
                store.cancel(&a).await.unwrap();
                store.cancel(&a).await.expect("cancelling nothing succeeds");
                assert_eq!(store.due(300).await.unwrap().len(), 1);
                assert!(store.schedule(&a, u64::MAX).await.is_err());
                // MySQL counts 0 for a row that already holds the time; a trigger does it here.
                conn.query(
                    "CREATE TRIGGER uncounted BEFORE UPDATE ON tenant_deletions \
                     BEGIN SELECT RAISE(IGNORE); END",
                )
                .statement()
                .await
                .unwrap();
                store.schedule(&b, 300).await.expect("already saved");
                conn.query("INSERT INTO tenant_deletions VALUES ('Bad Id', 1)")
                    .statement()
                    .await
                    .unwrap();
                assert!(store.due(300).await.is_err(), "a row that does not check");
                let missing = SqlDeletionSchedule::new("unregistered");
                assert!(missing.due(300).await.is_err());
            })
            .await;
    }
}
