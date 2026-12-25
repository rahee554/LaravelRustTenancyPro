//! The logic behind `tenant:activate` and `tenant:suspend`: changing a tenant's `tenants.status`.
//!
//! The decision ([`plan_status_change`]) is framework-free and tested without a database. The
//! write ([`set_status`], `laravel` feature) reads the row on the named central connection, decides,
//! then runs one bound `UPDATE` whose `WHERE` repeats every check (same previous status, not the
//! central database, not still provisioning when activating), so a race with another operator
//! changes nothing and is reported instead of overwritten.
//!
//! # Refusals
//!
//! - an invalid or unknown tenant id;
//! - a row that names the central database (the `RowError::CentralDatabase` rule of the MySQL
//!   loader, security review L5): it is never served, so it is never activated either;
//! - activating a row whose `tenant:create` has not finished (`provisioning` set, ADR-0008).
//!
//! Setting the status a tenant already has writes nothing, sends no event and succeeds.
//!
//! # Events and the request cache
//!
//! After a write, [`set_status`] sends [`TenantActivated`](crate::lifecycle::TenantActivated)
//! (new status `active`) or [`TenantSuspended`](crate::lifecycle::TenantSuspended) (new status
//! `suspended` or `blocked`) through `lifecycle::fire`, carrying only the id and the new status.
//! A change to `inactive` sends nothing: no transition event describes it.
//!
//! It does not touch the request cache. The `TenantRegistry` lives in the application's resolution
//! middleware (`InitializeTenancy::registry()`), which this function cannot reach, and a console
//! command runs in another process than the web server. The application must call
//! `registry().invalidate_tenant(&id)` after this returns a changed status (for example from a
//! `TenantSuspended` listener in the server process); otherwise each server keeps serving the
//! cached status until its cache entry expires (`TENANCY_PRO_CACHE_TTL`).

use super::AdminError;
use crate::backend::BackendError;
use crate::lifecycle::Transition;
use crate::tenant::{TenantId, TenantStatus};

/// Where the central `tenants` table lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CentralTenants<'a> {
    /// Name of the registered framework connection to the central database.
    pub connection: &'a str,
    /// Name of the central database. A row naming it is refused.
    pub database: &'a str,
}

/// The stored columns a status change is decided on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredStatus {
    /// Current `tenants.status`.
    pub status: TenantStatus,
    /// `tenants.database`; `None` for a tenant in default mode.
    pub database: Option<String>,
    /// Whether `tenant:create` is still working on the row.
    pub provisioning: bool,
}

/// What [`plan_status_change`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPlan {
    /// The tenant already has the requested status. Nothing is written.
    Unchanged,
    /// Write the new status over `from`.
    Change {
        /// The status the tenant has now.
        from: TenantStatus,
    },
}

/// Parses a status exactly as the `tenants.status` column spells it (`active`, `inactive`,
/// `suspended`, `blocked`). Anything else, including other casing or whitespace, is refused.
pub fn parse_status(value: &str) -> Result<TenantStatus, AdminError> {
    value.parse().map_err(AdminError::Tenant)
}

/// The transition event a change to `status` sends, or `None` for `inactive`.
pub fn transition_for(status: TenantStatus) -> Option<Transition> {
    match status {
        TenantStatus::Active => Some(Transition::Activated),
        TenantStatus::Suspended | TenantStatus::Blocked => Some(Transition::Suspended),
        TenantStatus::Inactive => None,
    }
}

/// Decides a status change for `id` from its stored row (`None` when there is none). Every
/// refusal happens here, before anything is written.
pub fn plan_status_change(
    id: &TenantId,
    stored: Option<&StoredStatus>,
    central_database: &str,
    new_status: TenantStatus,
) -> Result<StatusPlan, AdminError> {
    let stored = stored.ok_or_else(|| AdminError::Unknown(id.to_string()))?;
    if stored
        .database
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(central_database))
    {
        return Err(AdminError::DatabaseInUse(central_database.to_owned()));
    }
    if stored.status == new_status {
        return Ok(StatusPlan::Unchanged);
    }
    if new_status.is_servable() && stored.provisioning {
        return Err(refusal(format!(
            "refusing: tenant `{id}` is still being provisioned; finish it with the same \
             `tenant:create` or remove it with `{}`",
            super::give_up_command(id.as_str())
        )));
    }
    Ok(StatusPlan::Change {
        from: stored.status,
    })
}

fn refusal(message: String) -> AdminError {
    AdminError::Backend(BackendError::new(message))
}

/// Sets the status of tenant `id` to `new_status` on the central connection and returns the status
/// it had before. Idempotent: the current status is returned unchanged and nothing is written or
/// sent. Activating also removes the tenant's row in `tenant_deletions`, in the same transaction, so
/// a later suspension does not meet an old purge time (OPS-002). See the module documentation for
/// the refusals, the events, and the cache invalidation the caller owes.
///
/// # Errors
///
/// [`AdminError::Tenant`] for an invalid id, [`AdminError::Unknown`] for an unknown one,
/// [`AdminError::DatabaseInUse`] for the central database row, and [`AdminError::Backend`] for an
/// unfinished create, a concurrent change, or a database failure. None of them has written.
#[cfg(feature = "laravel")]
pub async fn set_status(
    central: CentralTenants<'_>,
    id: &str,
    new_status: TenantStatus,
) -> Result<TenantStatus, AdminError> {
    let id = TenantId::new(id)?;
    let conn = laravel::db::connection(central.connection)
        .map_err(|e| failed("the central database connection is unavailable", e))?;
    let stored = sql::read(&conn, &id).await?;
    let from = match plan_status_change(&id, stored.as_ref(), central.database, new_status)? {
        StatusPlan::Unchanged => return Ok(new_status),
        StatusPlan::Change { from } => from,
    };
    let changed = conn
        // Every query on `conn` in here joins the transaction (`docs/database.md`, Transactions).
        .transaction(async |_| {
            let changed = sql::change(&conn, &id, from, central.database, new_status).await?;
            if changed == 1 && new_status.is_servable() {
                sql::unschedule(&conn, &id).await?;
            }
            Ok(changed)
        })
        .await
        .map_err(|e| failed("saving the tenant status failed", e))?;
    if changed != 1 {
        return Err(refusal(format!(
            "refusing: tenant `{id}` changed while its status was being set; nothing was \
             written, rerun the command"
        )));
    }
    match transition_for(new_status) {
        Some(Transition::Activated) => {
            let event = crate::lifecycle::TenantActivated::new(&id, new_status);
            let _ = crate::lifecycle::fire(event).await;
        }
        Some(_) => {
            let event = crate::lifecycle::TenantSuspended::new(&id, new_status);
            let _ = crate::lifecycle::fire(event).await;
        }
        None => {}
    }
    Ok(from)
}

/// A database failure. The framework's message holds no credential (bound values, typed options).
#[cfg(feature = "laravel")]
fn failed(context: &str, cause: impl std::fmt::Display) -> AdminError {
    AdminError::Backend(BackendError::new(format!("{context}: {cause}")))
}

/// The statements, through the query builder: it quotes `database` (reserved on MySQL) and writes
/// placeholders for the driver, so they run on MySQL, MariaDB, PostgreSQL and SQLite.
#[cfg(feature = "laravel")]
mod sql {
    use laravel::db::{self, Connection, Values, col};

    use super::super::status_name;
    use super::{AdminError, StoredStatus, failed, refusal};
    use crate::tenant::{TenantId, TenantStatus};

    /// The row of `id` on the writer (no stale replica read), or `None`.
    pub(super) async fn read(
        conn: &Connection,
        id: &TenantId,
    ) -> Result<Option<StoredStatus>, AdminError> {
        let row = conn
            .table("tenants")
            .select(["status", "database", "provisioning"])
            .filter(col("id").eq(id.as_str()))
            .use_write_connection()
            .first::<(String, Option<String>, bool)>()
            .await
            .map_err(|e| failed("reading the tenant failed", e))?;
        let Some((status, database, provisioning)) = row else {
            return Ok(None);
        };
        // The stored value is not echoed: it is unvalidated data.
        let status = status.parse().map_err(|_| {
            refusal(format!(
                "refusing: tenant `{id}` has an invalid stored status"
            ))
        })?;
        Ok(Some(StoredStatus {
            status,
            database,
            provisioning,
        }))
    }

    /// Writes `to` over `from` unless the row changed since it was read or names the central
    /// database. Activation also requires a finished create. Returns how many rows changed.
    pub(super) async fn change(
        conn: &Connection,
        id: &TenantId,
        from: TenantStatus,
        central_database: &str,
        to: TenantStatus,
    ) -> laravel::Result<u64> {
        let values = Values::new()
            .set("status", status_name(to))
            .set("updated_at", db::raw!("CURRENT_TIMESTAMP"));
        conn.table("tenants")
            .filter(col("id").eq(id.as_str()))
            .filter(col("status").eq(status_name(from)))
            .filter(col("database").is_null() | col("database").ne(central_database))
            .when(to.is_servable(), |row| {
                row.filter(col("provisioning").eq(false))
            })
            .update(values)
            .await
    }

    /// Removes the scheduled deletion of `id`, if there is one.
    pub(super) async fn unschedule(conn: &Connection, id: &TenantId) -> laravel::Result<u64> {
        conn.table("tenant_deletions")
            .filter(col("tenant_id").eq(id.as_str()))
            .delete()
            .await
    }
}

#[cfg(test)]
mod exhaustive_tests;
#[cfg(test)]
mod tests;
