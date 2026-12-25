//! PostgreSQL: whose a database is while the earlier data of a restore is in its own schema.
//!
//! The mark moved there with the data. Without this look the database would seem to have none: the
//! restore could not go on, and `tenant:mark` would write into the empty schema, after which the
//! earlier data no longer goes back by itself.

use laravel::db::{AssertSqlSafe, Connection, DatabaseError};

use super::super::restoring::MARKED;
use super::super::{IdentityError, MARK_TABLE, MarkState};
use super::unavailable;
use crate::postgres::backup::KEPT_SCHEMA;
use crate::tenant::TenantId;

/// `state` is what the tenant's schema says, and not that the database is the tenant's own.
pub(super) async fn over(
    connection: &Connection,
    tenant: &TenantId,
    state: MarkState,
) -> Result<MarkState, IdentityError> {
    let there = format!(
        "SELECT 1::bigint FROM pg_catalog.pg_namespace WHERE nspname = '{KEPT_SCHEMA}'"
    );
    let there = connection
        .query(AssertSqlSafe(there))
        .use_write_connection()
        .scalar::<i64>()
        .await
        .map_err(|error| unavailable(tenant, "read", &error))?;
    if there.is_none() {
        return Ok(state);
    }
    let owner = format!(
        "SELECT tenant_id::text FROM \"{KEPT_SCHEMA}\".\"{MARK_TABLE}\" WHERE id = {MARKED}"
    );
    let owner = connection
        .query(AssertSqlSafe(owner))
        .use_write_connection()
        .scalar::<String>()
        .await;
    Ok(match owner {
        Ok(Some(owner)) if owner == tenant.as_str() => MarkState::Unfinished,
        Ok(Some(owner)) => MarkState::Other(TenantId::new(owner).ok()),
        // It had no mark, or only the owner login may look.
        Ok(None) => silent(state),
        Err(error) if has_no_answer(&error) => silent(state),
        Err(error) => return Err(unavailable(tenant, "read", &error)),
    })
}

/// The earlier data does not say whose it is.
fn silent(state: MarkState) -> MarkState {
    if state == MarkState::Missing {
        MarkState::Unfinished
    } else {
        state
    }
}

/// No such table, or no right to read it.
fn has_no_answer(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .and_then(|server| server.code.as_deref())
        .is_some_and(|code| ["42P01", "42501"].contains(&code))
}
