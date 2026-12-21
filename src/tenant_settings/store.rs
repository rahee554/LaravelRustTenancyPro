//! [`CentralSettingsStore`]: the [`SettingsBackend`] that keeps each tenant's settings in the
//! central database (feature `laravel`; the SQL is MySQL's, like the `tenants` migration).
//!
//! A tenant's settings are one JSON object in the `settings` column of its own `tenants` row (the
//! package's `create_tenants_table` migration). A setting is a top-level member whose value is a
//! JSON string. SQL `NULL` in the column means no settings.
//!
//! Scope and fail-closed rules:
//! - Every method takes the [`TenantScope`], and every statement is keyed `WHERE id = ?` on the
//!   scope's tenant id. No statement here runs without that predicate.
//! - The connection is named explicitly with `db::connection`, so a request's tenant default
//!   (`db::using_connection("tenant:<id>", ..)`) never redirects it, and nothing falls back to
//!   another database.
//! - A scope whose `tenants` row has gone is an error, never an empty result.
//! - A `settings` column holding JSON that isn't an object is refused, read or write, so the store
//!   never overwrites data it doesn't understand.
//! - Writes lock the row (`SELECT .. FOR UPDATE`) in a transaction, so the row's existence and
//!   shape are checked under the lock and concurrent writes can't interleave.
//!
//! Names, values and the member path `$."<name>"` ([`member_path`]) reach MySQL only as bound
//! values, hidden from query listeners, never spliced into the SQL text.

use std::fmt::{Display, Write as _};

use laravel::db::{self, Connection, Transaction};

use crate::backend::{BackendError, BackendResult};
use crate::scope::TenantScope;

use super::SettingsBackend;

/// Binds: path, path, tenant id.
const READ: &str = "SELECT JSON_TYPE(settings) AS shape, \
     JSON_TYPE(JSON_EXTRACT(settings, ?)) AS kind, \
     JSON_UNQUOTE(JSON_EXTRACT(settings, ?)) AS value \
     FROM tenants WHERE id = ?";

/// Binds: tenant id.
const LOCK_ROW: &str = "SELECT JSON_TYPE(settings) AS shape, JSON_LENGTH(settings) AS entries \
     FROM tenants WHERE id = ? FOR UPDATE";

/// Binds: path, tenant id.
const LOCK_MEMBER: &str = "SELECT JSON_TYPE(settings) AS shape, \
     JSON_TYPE(JSON_EXTRACT(settings, ?)) AS kind \
     FROM tenants WHERE id = ? FOR UPDATE";

/// Binds: path, value, tenant id.
const SET: &str = "UPDATE tenants SET settings = JSON_SET(COALESCE(settings, JSON_OBJECT()), ?, ?) \
     WHERE id = ?";

/// Binds: path, tenant id.
const REMOVE: &str = "UPDATE tenants SET settings = JSON_REMOVE(settings, ?) WHERE id = ?";

/// Binds: tenant id.
const CLEAR: &str = "UPDATE tenants SET settings = NULL WHERE id = ?";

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
        let path = member_path(name);
        let central = self.central()?;
        let row = central
            .query(READ)
            .bind(path.as_str())
            .bind(path.as_str())
            .bind(id)
            .use_write_connection()
            .select_one()
            .await
            .map_err(|e| fail("reading the tenant's setting failed", e))?
            .ok_or_else(gone)?;
        let read = |column: &str| {
            row.try_get::<Option<String>>(column)
                .map_err(|e| fail("reading the tenant's setting failed", e))
        };
        check_shape(read("shape")?.as_deref())?;
        stored_value(read("kind")?.as_deref(), read("value")?)
    }

    async fn put(&self, scope: &TenantScope, name: &str, value: &str) -> BackendResult<()> {
        let id = scope.tenant_id().as_str();
        let path = member_path(name);
        let central = self.central()?;
        central
            .transaction(async |tx| {
                lock_row(tx, id).await?;
                tx.query(SET)
                    .bind(path.as_str())
                    .bind(value)
                    .bind(id)
                    .update()
                    .await?;
                Ok(())
            })
            .await
            .map_err(|e| fail("writing the tenant's setting failed", e))
    }

    async fn forget(&self, scope: &TenantScope, name: &str) -> BackendResult<bool> {
        let id = scope.tenant_id().as_str();
        let path = member_path(name);
        let central = self.central()?;
        central
            .transaction(async |tx| {
                let kind = lock_member(tx, id, &path).await?;
                if kind.is_some() {
                    tx.query(REMOVE)
                        .bind(path.as_str())
                        .bind(id)
                        .update()
                        .await?;
                }
                Ok(had_value(kind.as_deref()))
            })
            .await
            .map_err(|e| fail("removing the tenant's setting failed", e))
    }

    async fn forget_all(&self, scope: &TenantScope) -> BackendResult<u64> {
        let id = scope.tenant_id().as_str();
        let central = self.central()?;
        central
            .transaction(async |tx| {
                let Some(entries) = lock_row(tx, id).await? else {
                    return Ok(0);
                };
                tx.query(CLEAR).bind(id).update().await?;
                Ok(u64::try_from(entries)?)
            })
            .await
            .map_err(|e| fail("removing the tenant's settings failed", e))
    }
}

/// Locks the tenant's row and checks its `settings` shape. Returns the object's member count, or
/// `None` when the column is SQL `NULL`.
async fn lock_row(tx: &mut Transaction<'_>, id: &str) -> laravel::Result<Option<i64>> {
    let row = tx
        .query(LOCK_ROW)
        .bind(id)
        .select_one()
        .await?
        .ok_or_else(gone)?;
    check_shape(row.try_get::<Option<String>>("shape")?.as_deref())?;
    row.try_get::<Option<i64>>("entries")
}

/// Locks the tenant's row, checks its `settings` shape, and returns the JSON type of the member at
/// `path` (`None` when there is no such member).
async fn lock_member(
    tx: &mut Transaction<'_>,
    id: &str,
    path: &str,
) -> laravel::Result<Option<String>> {
    let row = tx
        .query(LOCK_MEMBER)
        .bind(path)
        .bind(id)
        .select_one()
        .await?
        .ok_or_else(gone)?;
    check_shape(row.try_get::<Option<String>>("shape")?.as_deref())?;
    row.try_get::<Option<String>>("kind")
}

/// The MySQL JSON path of the top-level member `name`: `$."<name>"`, with `"` and `\` escaped and
/// any control character written as `\uXXXX`, as in a JSON string. MySQL reads a quoted path key as
/// a JSON string, so every name, dots and spaces included, addresses exactly one member.
fn member_path(name: &str) -> String {
    let mut path = String::with_capacity(name.len() + 5);
    path.push_str("$.\"");
    for c in name.chars() {
        match c {
            '"' => path.push_str("\\\""),
            '\\' => path.push_str("\\\\"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(path, "\\u{:04x}", u32::from(c));
            }
            c => path.push(c),
        }
    }
    path.push('"');
    path
}

/// Refuses a `settings` column that is JSON but not an object. `None` is SQL `NULL`: no settings.
fn check_shape(shape: Option<&str>) -> BackendResult<()> {
    match shape {
        None | Some("OBJECT") => Ok(()),
        Some(_) => Err(BackendError::new(
            "the tenant's settings column isn't a JSON object; refusing to use it",
        )),
    }
}

/// A member's value from its JSON type and unquoted text. An absent member or JSON `null` is no
/// value; anything but a JSON string is refused rather than guessed at.
fn stored_value(kind: Option<&str>, value: Option<String>) -> BackendResult<Option<String>> {
    match kind {
        None | Some("NULL") => Ok(None),
        Some("STRING") => value
            .map(Some)
            .ok_or_else(|| BackendError::new("the stored setting has no text")),
        Some(_) => Err(BackendError::new("the stored setting isn't a JSON string")),
    }
}

/// Whether a member of this JSON type is a value. As in [`stored_value`], JSON `null` is none.
fn had_value(kind: Option<&str>) -> bool {
    kind.is_some_and(|kind| kind != "NULL")
}

fn gone() -> BackendError {
    BackendError::new("the scope's tenant has no row in the central tenants table")
}

fn fail(context: &str, cause: impl Display) -> BackendError {
    BackendError::new(format!("{context}: {cause}"))
}

#[cfg(test)]
mod tests;
