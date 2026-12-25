//! [`SqlPendingStore`]: the `tenant_pending_databases` table on a named central connection.
//!
//! Plain bound SQL through `db::query!`, which writes each driver's own placeholders. Every change
//! is one conditional statement, so the database itself decides which of two callers wins.

use laravel::db::{self, Connection, Driver, Row};

use super::{PendingDatabase, PendingState, PendingStore};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::tenant::{DatabaseName, TenantId};

/// The central table of pre-created databases.
pub const PENDING_TABLE: &str = "tenant_pending_databases";

/// The records in the central database, through the framework connection named at construction.
#[derive(Debug, Clone)]
pub struct SqlPendingStore {
    connection: String,
}

impl SqlPendingStore {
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

fn read(cause: impl std::fmt::Display) -> BackendError {
    failed("reading the pre-created databases failed", cause)
}

fn write(cause: impl std::fmt::Display) -> BackendError {
    failed("saving the pre-created database failed", cause)
}

/// Migration names never hold a newline.
fn joined(migrations: &[String]) -> String {
    migrations.join("\n")
}

fn decode(row: &Row) -> BackendResult<PendingDatabase> {
    let invalid = || BackendError::new("the pre-created database table has an invalid row");
    let name: String = row.try_get("name").map_err(read)?;
    let state: String = row.try_get("state").map_err(read)?;
    let migrations: String = row.try_get("migrations").map_err(read)?;
    let claimed_by: Option<String> = row.try_get("claimed_by").map_err(read)?;
    Ok(PendingDatabase {
        name: DatabaseName::new(name).map_err(|_| invalid())?,
        state: PendingState::parse(&state).ok_or_else(invalid)?,
        migrations: migrations.lines().map(str::to_owned).collect(),
        claimed_by: claimed_by
            .map(TenantId::new)
            .transpose()
            .map_err(|_| invalid())?,
    })
}

impl PendingStore for SqlPendingStore {
    fn list(&self) -> BoxFuture<'_, BackendResult<Vec<PendingDatabase>>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let rows = db::query!(
                conn,
                "SELECT name, state, migrations, claimed_by FROM tenant_pending_databases \
                 ORDER BY name"
            )
            .use_write_connection()
            .select()
            .await
            .map_err(read)?;
            rows.iter().map(decode).collect()
        })
    }

    fn insert<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let name = name.as_str();
            db::query!(
                conn,
                "INSERT INTO tenant_pending_databases (name, state, migrations) \
                 VALUES ({name}, 'building', '')"
            )
            .insert()
            .await
            .map(|_| ())
            .map_err(write)
        })
    }

    fn publish<'a>(
        &'a self,
        name: &'a DatabaseName,
        from: PendingState,
        migrations: &'a [String],
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let (name, from) = (name.as_str(), from.as_str());
            let migrations = joined(migrations);
            let migrations = migrations.as_str();
            // In a transaction so the framework never runs it twice, which would report `false`.
            conn.transaction(async |tx| {
                db::query!(
                    tx,
                    "UPDATE tenant_pending_databases SET state = 'ready', \
                     migrations = {migrations} WHERE name = {name} AND state = {from}"
                )
                .update()
                .await
            })
            .await
            .map(|changed| changed > 0)
            .map_err(write)
        })
    }

    fn claim<'a>(
        &'a self,
        name: &'a DatabaseName,
        id: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let (name, id) = (name.as_str(), id.as_str());
            // In a transaction, as `publish`.
            let changed = conn
                .transaction(async |tx| {
                    db::query!(
                        tx,
                        "UPDATE tenant_pending_databases SET state = 'claimed', claimed_by = {id} \
                         WHERE name = {name} AND state = 'ready'"
                    )
                    .update()
                    .await
                })
                .await;
            match changed {
                Ok(changed) => Ok(changed > 0),
                // `claimed_by` is unique: this id already holds another one.
                Err(e) if db::is_unique_violation(&e) => Ok(false),
                Err(e) => Err(write(e)),
            }
        })
    }

    fn release<'a>(
        &'a self,
        name: &'a DatabaseName,
        id: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let (name, id) = (name.as_str(), id.as_str());
            db::query!(
                conn,
                "UPDATE tenant_pending_databases SET state = 'ready', claimed_by = NULL \
                 WHERE name = {name} AND state = 'claimed' AND claimed_by = {id}"
            )
            .update()
            .await
            .map(|changed| changed > 0)
            .map_err(write)
        })
    }

    fn set_state<'a>(
        &'a self,
        name: &'a DatabaseName,
        from: PendingState,
        to: PendingState,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let (name, from, to) = (name.as_str(), from.as_str(), to.as_str());
            db::query!(
                conn,
                "UPDATE tenant_pending_databases SET state = {to} \
                 WHERE name = {name} AND state = {from}"
            )
            .update()
            .await
            .map(|changed| changed > 0)
            .map_err(write)
        })
    }

    fn delete<'a>(&'a self, name: &'a DatabaseName) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let name = name.as_str();
            db::query!(
                conn,
                "DELETE FROM tenant_pending_databases WHERE name = {name}"
            )
            .delete()
            .await
            .map(|_| ())
            .map_err(write)
        })
    }

    fn tenant_naming<'a>(
        &'a self,
        name: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<Option<bool>>> {
        Box::pin(async move {
            let conn = self.connection()?;
            let name = name.as_str();
            // `database` is reserved in MySQL and MariaDB; PostgreSQL has no backticks.
            let query = if conn.driver() == Driver::Postgres {
                db::query!(
                    conn,
                    "SELECT provisioning FROM tenants WHERE database = {name}"
                )
            } else {
                db::query!(
                    conn,
                    "SELECT provisioning FROM tenants WHERE `database` = {name}"
                )
            };
            let flag = query
                .use_write_connection()
                .scalar::<i64>()
                .await
                .map_err(read)?;
            Ok(flag.map(|flag| flag != 0))
        })
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
