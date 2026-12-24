//! [`SqlDeletionSchedule`]: the `tenant_deletions` table on a named central connection.
//!
//! Plain bound SQL that MySQL, MariaDB, PostgreSQL and SQLite all accept. The table's foreign key
//! removes a tenant's schedule together with its `tenants` row, so a tenant made later under the
//! same id does not inherit it. A row the crate did not write (an id or time that does not check)
//! fails the whole read, so nothing is purged on a guess.

use laravel::db::{Connection, Row};

use super::{DeletionSchedule, ScheduledDeletion};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::tenant::TenantId;

/// The central table that holds scheduled deletions.
pub const DELETIONS_TABLE: &str = "tenant_deletions";

/// Binds: now.
const DUE: &str = "SELECT tenant_id, purge_after FROM tenant_deletions WHERE purge_after <= ?";
/// Binds: purge after, tenant id.
const UPDATE: &str = "UPDATE tenant_deletions SET purge_after = ? WHERE tenant_id = ?";
/// Binds: tenant id, purge after.
const INSERT: &str = "INSERT INTO tenant_deletions (tenant_id, purge_after) VALUES (?, ?)";
/// Binds: tenant id.
const DELETE: &str = "DELETE FROM tenant_deletions WHERE tenant_id = ?";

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
        laravel::db::connection(&self.connection)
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

impl DeletionSchedule for SqlDeletionSchedule {
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        purge_after: u64,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let at = column(purge_after)?;
            let save = |e| failed("saving the scheduled deletion failed", e);
            let updated = conn
                .query(UPDATE)
                .bind(at)
                .bind(id.as_str())
                .update()
                .await
                .map_err(save)?;
            if updated == 0 {
                // No row yet, or MySQL counted 0 because the row already holds this time.
                let inserted = conn.query(INSERT).bind(id.as_str()).bind(at).insert().await;
                match inserted {
                    Ok(_) => {}
                    // The row exists after all: a repeat, or another process was first.
                    Err(e) if laravel::db::is_unique_violation(&e) => {
                        let again = conn.query(UPDATE).bind(at).bind(id.as_str());
                        again.update().await.map_err(save)?;
                    }
                    Err(e) => return Err(save(e)),
                }
            }
            Ok(())
        })
    }

    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.connection()?
                .query(DELETE)
                .bind(id.as_str())
                .delete()
                .await
                .map(|_| ())
                .map_err(|e| failed("removing the scheduled deletion failed", e))
        })
    }

    fn due(&self, now: u64) -> BoxFuture<'_, BackendResult<Vec<ScheduledDeletion>>> {
        Box::pin(async move {
            // The writer, so a schedule cancelled a moment ago is not seen as due.
            let rows = self
                .connection()?
                .query(DUE)
                .bind(column(now)?)
                .use_write_connection()
                .select()
                .await
                .map_err(|e| failed("reading scheduled deletions failed", e))?;
            rows.iter().map(decode).collect()
        })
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
