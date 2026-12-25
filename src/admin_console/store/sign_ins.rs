//! `tenancy_admin_sign_ins`: single-use sign-in links. The caller makes the selector and the
//! verifier; only a keyed hash of each comes here.
//!
//! A try is claimed with [`claim_try`] before the verifier is checked, so requests sent at the
//! same moment cannot get more than [`MAX_TRIES`] guesses between them.

use laravel::db::{Connection, Values, col};

use super::{operators, sessions};
use crate::secret::Secret;

const TABLE: &str = "tenancy_admin_sign_ins";

/// How long a link lives, in seconds.
pub(crate) const LINK_LIFETIME: i64 = 600;
/// Tries a link allows. The last wrong one burns it.
pub(crate) const MAX_TRIES: i64 = 5;

/// A live link.
#[derive(Debug)]
pub(crate) struct SignIn {
    pub(crate) operator: String,
    pub(crate) verifier_hash: Secret,
    /// Part of the verifier's keyed hash, so moving it by hand breaks the link.
    pub(crate) expires_at: i64,
}

/// Stores a new link. The operator's earlier links are cancelled, and expired links and sessions
/// are deleted.
pub(crate) async fn replace(
    conn: &Connection,
    selector: &str,
    operator: &str,
    verifier_hash: &Secret,
    now: i64,
) -> laravel::Result<()> {
    operators::check_name(operator)?;
    conn.transaction(async |_| {
        conn.table(TABLE)
            .filter(col("expires_at").le(now))
            .delete()
            .await?;
        sessions::purge_expired(conn, now).await?;
        cancel(conn, operator).await?;
        let row = Values::new()
            .set("selector", selector)
            .set("operator", operator)
            .set("verifier_hash", verifier_hash.expose())
            .set("attempts", 0i64)
            .set("expires_at", now.saturating_add(LINK_LIFETIME));
        conn.table(TABLE).insert(row).await?;
        Ok(())
    })
    .await
}

/// Deletes every link of the operator.
pub(crate) async fn cancel(conn: &Connection, operator: &str) -> laravel::Result<u64> {
    if !operators::valid_name(operator) {
        return Ok(0);
    }
    conn.table(TABLE)
        .filter(col("operator").eq(operator))
        .delete()
        .await
}

/// Deletes every link. Returns how many there were.
pub(crate) async fn cancel_all(conn: &Connection) -> laravel::Result<u64> {
    conn.table(TABLE).delete().await
}

/// The link of this selector, if it is unused, unexpired and has a try left.
pub(crate) async fn find_live(
    conn: &Connection,
    selector: &str,
    now: i64,
) -> laravel::Result<Option<SignIn>> {
    let row = conn
        .table(TABLE)
        .select(["operator", "verifier_hash", "expires_at"])
        .filter(col("selector").eq(selector))
        .filter(col("used_at").is_null())
        .filter(col("expires_at").gt(now))
        .filter(col("attempts").lt(MAX_TRIES))
        .use_write_connection()
        .first::<(String, String, i64)>()
        .await?;
    Ok(row.map(|(operator, hash, expires_at)| SignIn {
        operator,
        verifier_hash: Secret::new(hash),
        expires_at,
    }))
}

/// Whether a link of this selector exists and has not expired, used up or not.
pub(crate) async fn is_unexpired(
    conn: &Connection,
    selector: &str,
    now: i64,
) -> laravel::Result<bool> {
    let row = conn
        .table(TABLE)
        .select(["operator"])
        .filter(col("selector").eq(selector))
        .filter(col("expires_at").gt(now))
        .use_write_connection()
        .first::<(String,)>()
        .await?;
    Ok(row.is_some())
}

/// Takes one of the link's tries. False when the link is dead or has none left: then the caller
/// must not check the verifier.
pub(crate) async fn claim_try(
    conn: &Connection,
    selector: &str,
    now: i64,
) -> laravel::Result<bool> {
    let changed = conn
        .table(TABLE)
        .filter(col("selector").eq(selector))
        .filter(col("used_at").is_null())
        .filter(col("expires_at").gt(now))
        .filter(col("attempts").lt(MAX_TRIES))
        .increment("attempts", 1i64)
        .await?;
    Ok(changed == 1)
}

/// Uses the link up. True for exactly one caller. Run it in the transaction that creates the
/// session: outside one the framework may send the update again after a lost connection.
pub(crate) async fn mark_used(
    conn: &Connection,
    selector: &str,
    now: i64,
) -> laravel::Result<bool> {
    let changed = conn
        .table(TABLE)
        .filter(col("selector").eq(selector))
        .filter(col("used_at").is_null())
        .filter(col("expires_at").gt(now))
        .filter(col("attempts").le(MAX_TRIES))
        .update(Values::new().set("used_at", now))
        .await?;
    Ok(changed == 1)
}
