//! What the rest of the package asks about moves: whether other work on a tenant must wait, and
//! which tenants moved lately.
//!
//! An application that has not run the package's newest central migrations has no journal, so no
//! tenant of it moves. Any other failure to read the journal is an error.

use std::collections::BTreeMap;

use laravel::context::Context;
use laravel::db::{self, Connection, DatabaseError, col};

use super::journal::{MOVES, now};
use super::state::{Kept, MoveState};
use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::lookup::connection;
use crate::request_path::{central_name, is_known};
use crate::tenant::TenantId;

/// How long a switch is reported to the request path. Longer than any tenant record is cached
/// ([`MAX_CACHE_TTL_SECS`](crate::config::MAX_CACHE_TTL_SECS)).
const REPORTED: i64 = 2 * 86_400;

/// Whether the statement failed because the journal's table does not exist.
fn no_journal(error: &laravel::Error) -> bool {
    let Some(error) = error.downcast_ref::<DatabaseError>() else {
        return false;
    };
    let server = error.as_server_error();
    let code = server.and_then(|server| server.code.as_deref());
    let errno = server.and_then(|server| server.mysql_errno);
    code == Some("42P01")
        || errno == Some(1146)
        || error.to_string().contains("no such table: tenant_moves")
}

async fn last(conn: &Connection, tenant: &str) -> laravel::Result<Option<(MoveState, Kept)>> {
    let row = conn
        .table(MOVES)
        .select(["state", "kept"])
        .filter(col("tenant_id").eq(tenant))
        .order_by(col("id").desc())
        .use_write_connection()
        .first::<(String, Option<String>)>()
        .await?;
    row.map(|(state, kept)| {
        let state = state.parse::<MoveState>();
        match (state, Kept::parse(kept.as_deref())) {
            (Ok(state), Ok(kept)) => Ok((state, kept)),
            _ => Err(laravel::Error::msg("the journal of moves cannot be read")),
        }
    })
    .transpose()
}

async fn last_move(tenant: &TenantId) -> BackendResult<Option<(MoveState, Kept)>> {
    if Context::current().is_none() {
        return Ok(None);
    }
    let failed = |_| BackendError::new("reading the journal of moves failed");
    // Such an application cannot begin a move, and its central tables may not be the package's.
    if !is_known().await.map_err(failed)? {
        return Ok(None);
    }
    let conn = connection(&central_name().await.map_err(failed)?)?;
    match last(&conn, tenant.as_str()).await {
        Ok(found) => Ok(found),
        Err(error) if no_journal(&error) => Ok(None),
        Err(error) => Err(failed(error)),
    }
}

/// Whether the tenant's database is being moved now.
pub(crate) async fn is_moving(tenant: &TenantId) -> BackendResult<bool> {
    Ok(last_move(tenant)
        .await?
        .is_some_and(|(state, _)| !state.has_ended() && state != MoveState::Discarding))
}

/// Refuses work that writes to the tenant's database while it moves.
pub(crate) async fn refuse_while_moving(tenant: &TenantId) -> BackendResult<()> {
    if is_moving(tenant).await? {
        return Err(BackendError::new(format!(
            "refusing: the database of tenant `{tenant}` is being moved (see `tenant:convert \
             {tenant} --status`)"
        )));
    }
    Ok(())
}

/// [`refuse_while_moving`] for a backend that gets a [`Target`](crate::plan::Target).
pub(crate) async fn refuse_target(target: &crate::plan::Target) -> BackendResult<()> {
    let crate::plan::Target::Tenant(id) = target else {
        return Ok(());
    };
    match TenantId::new(id.as_str()) {
        Ok(id) => refuse_while_moving(&id).await,
        // No such tenant can move; the backend refuses the id itself.
        Err(_) => Ok(()),
    }
}

/// Refuses to drop a tenant that moves, or whose other database is still kept: that one would be
/// left without an owner.
#[cfg(any(feature = "mysql", feature = "postgres", feature = "sqlite"))]
pub(crate) async fn refuse_drop(tenant: &TenantId) -> BackendResult<()> {
    let Some((state, kept)) = last_move(tenant).await? else {
        return Ok(());
    };
    if !state.has_ended() {
        return Err(BackendError::new(format!(
            "refusing: a move of tenant `{tenant}` is not finished"
        )));
    }
    if kept != Kept::Nothing && state != MoveState::Discarded {
        return Err(BackendError::new(format!(
            "refusing: a database from the last move of tenant `{tenant}` is still kept; run \
             `tenant:discard-old {tenant}` first"
        )));
    }
    Ok(())
}

/// The tenants whose record changed to another database lately, each with a text that is new for
/// every switch.
pub(crate) async fn moved_lately(conn: &Connection) -> laravel::Result<BTreeMap<String, String>> {
    let since = now() - REPORTED;
    let rows = db::query!(
        conn,
        "SELECT tenant_id, token, switched_at, state FROM tenant_moves \
         WHERE switched_at >= {since} ORDER BY id"
    )
    .use_write_connection()
    .select_as::<(String, String, i64, String)>()
    .await;
    match rows {
        Ok(rows) => Ok(rows
            .into_iter()
            .map(|(tenant, token, at, state)| {
                let back = matches!(state.as_str(), "back_switched" | "returned");
                (tenant, format!("{token}:{at}:{back}"))
            })
            .collect()),
        Err(error) if no_journal(&error) => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}
