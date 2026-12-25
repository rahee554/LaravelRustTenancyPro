//! [`CentralSettingsStore`]: the [`SettingsBackend`] that keeps each tenant's settings in the
//! central database (feature `laravel`), on MySQL, MariaDB, PostgreSQL or SQLite.
//!
//! A tenant's settings are one JSON object in the `settings` column of its own `tenants` row (the
//! package's `create_tenants_table` migration). A setting is a top-level member whose value is a
//! JSON string. SQL `NULL` in the column means no settings. The object is read and written whole,
//! and parsed here, so no engine's JSON functions are used.
//!
//! Scope and fail-closed rules:
//! - Every method takes the [`TenantScope`], and every statement is keyed `WHERE id = ..` on the
//!   scope's tenant id. No statement here runs without that predicate.
//! - The connection is named explicitly with `db::connection`, so a request's tenant default
//!   (`db::using_connection("tenant:<id>", ..)`) never redirects it, and nothing falls back to
//!   another database.
//! - A scope whose `tenants` row has gone is an error, never an empty result.
//! - A `settings` column holding JSON that isn't an object is refused, read or write, so the store
//!   never overwrites data it doesn't understand.
//! - Writes run in a transaction that first updates the row to itself. That locks the row on
//!   MySQL, MariaDB and PostgreSQL and takes SQLite's write lock, so concurrent writes of one
//!   tenant run one after the other.
//!
//! Names and values reach the database only as bound values, hidden from query listeners, never
//! spliced into the SQL text.

use std::fmt::Display;

use laravel::db::{self, Connection, Transaction};
use serde_json::{Map, Value};

use crate::backend::{BackendError, BackendResult};
use crate::scope::TenantScope;

use super::SettingsBackend;

/// The `settings` object of one tenant.
type Members = Map<String, Value>;

/// Per-tenant settings in the central `tenants.settings` JSON column. Holds only the name of the
/// central connection; every call reaches the database through the framework, so it must run
/// inside the application (a request, a command or `Application::scope`).
#[derive(Debug, Clone)]
pub struct CentralSettingsStore {
    connection: String,
}

impl CentralSettingsStore {
    /// A store on the framework connection registered as `central_connection`, the one that holds
    /// the `tenants` table.
    pub fn new(central_connection: impl Into<String>) -> Self {
        Self {
            connection: central_connection.into(),
        }
    }

    fn central(&self) -> BackendResult<Connection> {
        db::connection(&self.connection)
            .map_err(|e| fail("the central database connection is unavailable", e))
    }
}

impl SettingsBackend for CentralSettingsStore {
    async fn get(&self, scope: &TenantScope, name: &str) -> BackendResult<Option<String>> {
        let id = scope.tenant_id().as_str();
        let central = self.central()?;
        let row = db::query!(central, "SELECT settings FROM tenants WHERE id = {id}")
            .use_write_connection()
            .select_one()
            .await
            .map_err(|e| fail("reading the tenant's setting failed", e))?
            .ok_or_else(gone)?;
        let column = row
            .try_get::<Option<Value>>("settings")
            .map_err(|e| fail("reading the tenant's setting failed", e))?;
        string_member(members(column)?.unwrap_or_default().remove(name))
    }

    async fn put(&self, scope: &TenantScope, name: &str, value: &str) -> BackendResult<()> {
        let id = scope.tenant_id().as_str();
        let central = self.central()?;
        central
            .transaction(async |tx| {
                let mut object = locked_members(tx, id).await?.unwrap_or_default();
                object.insert(name.to_owned(), Value::String(value.to_owned()));
                save(tx, id, object).await
            })
            .await
            .map_err(|e| fail("writing the tenant's setting failed", e))
    }

    async fn forget(&self, scope: &TenantScope, name: &str) -> BackendResult<bool> {
        let id = scope.tenant_id().as_str();
        let central = self.central()?;
        central
            .transaction(async |tx| {
                let Some(mut object) = locked_members(tx, id).await? else {
                    return Ok(false);
                };
                let Some(removed) = object.remove(name) else {
                    return Ok(false);
                };
                save(tx, id, object).await?;
                // JSON `null` was never a value.
                Ok(!removed.is_null())
            })
            .await
            .map_err(|e| fail("removing the tenant's setting failed", e))
    }

    async fn forget_all(&self, scope: &TenantScope) -> BackendResult<u64> {
        let id = scope.tenant_id().as_str();
        let central = self.central()?;
        central
            .transaction(async |tx| {
                let Some(object) = locked_members(tx, id).await? else {
                    return Ok(0);
                };
                db::query!(tx, "UPDATE tenants SET settings = NULL WHERE id = {id}")
                    .statement()
                    .await?;
                Ok(u64::try_from(object.len())?)
            })
            .await
            .map_err(|e| fail("removing the tenant's settings failed", e))
    }
}

/// Locks the tenant's row, then reads its settings object. `None` is SQL `NULL`.
async fn locked_members(tx: &mut Transaction<'_>, id: &str) -> laravel::Result<Option<Members>> {
    db::query!(tx, "UPDATE tenants SET settings = settings WHERE id = {id}")
        .statement()
        .await?;
    let row = db::query!(tx, "SELECT settings FROM tenants WHERE id = {id}")
        .select_one()
        .await?
        .ok_or_else(gone)?;
    Ok(members(row.try_get::<Option<Value>>("settings")?)?)
}

async fn save(tx: &mut Transaction<'_>, id: &str, object: Members) -> laravel::Result<()> {
    let text = serde_json::to_string(&Value::Object(object))?;
    db::query!(tx, "UPDATE tenants SET settings = {text} WHERE id = {id}")
        .statement()
        .await?;
    Ok(())
}

/// Refuses a `settings` column that is JSON but not an object. `None` is SQL `NULL`: no settings.
fn members(column: Option<Value>) -> BackendResult<Option<Members>> {
    match column {
        None => Ok(None),
        Some(Value::Object(object)) => Ok(Some(object)),
        Some(_) => Err(BackendError::new(
            "the tenant's settings column isn't a JSON object; refusing to use it",
        )),
    }
}

/// A member's value. An absent member or JSON `null` is no value; anything but a JSON string is
/// refused rather than guessed at.
fn string_member(member: Option<Value>) -> BackendResult<Option<String>> {
    match member {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(BackendError::new("the stored setting isn't a JSON string")),
    }
}

fn gone() -> BackendError {
    BackendError::new("the scope's tenant has no row in the central tenants table")
}

fn fail(context: &str, cause: impl Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

#[cfg(test)]
mod tests;
