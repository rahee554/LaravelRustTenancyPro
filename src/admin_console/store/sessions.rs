//! `tenancy_admin_sessions`: found by a keyed hash of the session id, which is all the table holds
//! of it (ADR-0013 section 6). The CSRF token is itself a keyed hash of the session id, operator,
//! absolute limit and time of the last code, so a row written or changed by hand is not a session.

use laravel::db::{Connection, Values, col};

use super::operators;
use crate::admin_console::secrets::{keyed, token_matches};
use crate::secret::Secret;

const TABLE: &str = "tenancy_admin_sessions";
/// Length of the `csrf` column: 192 bits of the keyed hash.
const CSRF_LENGTH: usize = 48;

fn id_hash(key: &Secret, id: &str) -> Secret {
    keyed(key, &["session", id])
}

fn csrf_of(key: &Secret, id: &str, operator: &str, expires_at: i64, code_at: i64) -> Secret {
    let (until, code) = (expires_at.to_string(), code_at.to_string());
    let hash = keyed(key, &["csrf", id, operator, &until, &code]);
    Secret::new(&hash.expose()[..CSRF_LENGTH])
}

/// How long after a one-time code an action of level Danger is allowed, in seconds.
pub(crate) const FRESH_CODE: i64 = 300;
/// Wrong codes that end a session.
pub(crate) const MAX_CODE_TRIES: i64 = 5;
/// `last_seen_at` is written at most this often, in seconds.
pub(crate) const TOUCH_EVERY: i64 = 60;

/// A live session.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) id_hash: Secret,
    pub(crate) operator: String,
    pub(crate) csrf: Secret,
    pub(crate) created_at: i64,
    pub(crate) last_seen_at: i64,
    pub(crate) expires_at: i64,
    pub(crate) code_at: i64,
}

impl Session {
    /// Whether a code was entered within the last [`FRESH_CODE`] seconds.
    pub(crate) fn is_fresh(&self, now: i64) -> bool {
        (0..FRESH_CODE).contains(&now.saturating_sub(self.code_at))
    }
}

/// A session as the list shows it: no id and no token.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) operator: String,
    pub(crate) created_at: i64,
    pub(crate) last_seen_at: i64,
}

/// Stores a new session for `id`, valid for `lifetime` seconds. Signing in counts as a code.
pub(crate) async fn create(
    conn: &Connection,
    key: &Secret,
    id: &Secret,
    operator: &str,
    now: i64,
    lifetime: i64,
) -> laravel::Result<()> {
    operators::check_name(operator)?;
    let expires_at = now.saturating_add(lifetime);
    let csrf = csrf_of(key, id.expose(), operator, expires_at, now);
    let row = Values::new()
        .set("id_hash", id_hash(key, id.expose()).expose())
        .set("operator", operator)
        .set("csrf", csrf.expose())
        .set("created_at", now)
        .set("last_seen_at", now)
        .set("expires_at", expires_at)
        .set("code_at", now)
        .set("failed_codes", 0i64);
    conn.table(TABLE).insert(row).await?;
    Ok(())
}

/// The session of this id, if it is inside both its absolute and its idle limit.
pub(crate) async fn find(
    conn: &Connection,
    key: &Secret,
    id: &str,
    now: i64,
    idle: i64,
) -> laravel::Result<Option<Session>> {
    let hash = id_hash(key, id);
    let row = conn
        .table(TABLE)
        .select([
            "operator",
            "csrf",
            "created_at",
            "last_seen_at",
            "expires_at",
            "code_at",
        ])
        .filter(col("id_hash").eq(hash.expose()))
        .filter(col("expires_at").gt(now))
        .filter(col("last_seen_at").gt(now.saturating_sub(idle)))
        .filter(col("failed_codes").lt(MAX_CODE_TRIES))
        .use_write_connection()
        .first::<(String, String, i64, i64, i64, i64)>()
        .await?;
    let Some((operator, csrf, created_at, last_seen_at, expires_at, code_at)) = row else {
        return Ok(None);
    };
    let expected = csrf_of(key, id, &operator, expires_at, code_at);
    if !token_matches(&csrf, &expected) {
        return Ok(None);
    }
    Ok(Some(Session {
        id_hash: hash,
        operator,
        csrf: expected,
        created_at,
        last_seen_at,
        expires_at,
        code_at,
    }))
}

/// Moves the time of the last code of a session, sealed as [`create`] seals it.
#[cfg(all(test, feature = "sqlite"))]
pub(crate) async fn set_code_at(
    conn: &Connection,
    key: &Secret,
    id: &str,
    session: &Session,
    code_at: i64,
) -> laravel::Result<()> {
    let csrf = csrf_of(key, id, &session.operator, session.expires_at, code_at);
    let values = Values::new()
        .set("csrf", csrf.expose())
        .set("code_at", code_at);
    conn.table(TABLE)
        .filter(col("id_hash").eq(session.id_hash.expose()))
        .update(values)
        .await?;
    Ok(())
}

/// Extends the idle limit, writing at most once per [`TOUCH_EVERY`]. Background polling does not
/// call this.
pub(crate) async fn touch(conn: &Connection, session: &Session, now: i64) -> laravel::Result<()> {
    conn.table(TABLE)
        .filter(col("id_hash").eq(session.id_hash.expose()))
        .filter(col("last_seen_at").le(now.saturating_sub(TOUCH_EVERY)))
        .update(Values::new().set("last_seen_at", now))
        .await?;
    Ok(())
}

/// After a fresh code: gives the session a new id and a new CSRF token. False when the session is
/// already gone.
pub(crate) async fn renew(
    conn: &Connection,
    key: &Secret,
    session: &Session,
    new_id: &Secret,
    now: i64,
) -> laravel::Result<bool> {
    let csrf = csrf_of(
        key,
        new_id.expose(),
        &session.operator,
        session.expires_at,
        now,
    );
    let values = Values::new()
        .set("id_hash", id_hash(key, new_id.expose()).expose())
        .set("csrf", csrf.expose())
        .set("code_at", now)
        .set("last_seen_at", now)
        .set("failed_codes", 0i64);
    let changed = conn
        .table(TABLE)
        .filter(col("id_hash").eq(session.id_hash.expose()))
        // The try that brought the right code is already counted.
        .filter(col("failed_codes").le(MAX_CODE_TRIES))
        .update(values)
        .await?;
    Ok(changed == 1)
}

/// Takes one of the session's [`MAX_CODE_TRIES`] before a code is looked at, so that codes sent
/// at the same moment cannot all be tried. False when none is left.
pub(crate) async fn claim_try(conn: &Connection, session: &Session) -> laravel::Result<bool> {
    let changed = conn
        .table(TABLE)
        .filter(col("id_hash").eq(session.id_hash.expose()))
        .filter(col("failed_codes").lt(MAX_CODE_TRIES))
        .increment("failed_codes", 1i64)
        .await?;
    Ok(changed == 1)
}

/// After a wrong code: ends the session when that was its last try, and says whether it did.
pub(crate) async fn end_if_spent(conn: &Connection, session: &Session) -> laravel::Result<bool> {
    let ended = conn
        .table(TABLE)
        .filter(col("id_hash").eq(session.id_hash.expose()))
        .filter(col("failed_codes").ge(MAX_CODE_TRIES))
        .delete()
        .await?;
    Ok(ended > 0)
}

/// Ends one session (sign-out). False when it was already gone.
pub(crate) async fn end(conn: &Connection, session: &Session) -> laravel::Result<bool> {
    let ended = conn
        .table(TABLE)
        .filter(col("id_hash").eq(session.id_hash.expose()))
        .delete()
        .await?;
    Ok(ended > 0)
}

/// Ends every session of the operator. Returns how many there were.
pub(crate) async fn end_operator(conn: &Connection, operator: &str) -> laravel::Result<u64> {
    if !operators::valid_name(operator) {
        return Ok(0);
    }
    conn.table(TABLE)
        .filter(col("operator").eq(operator))
        .delete()
        .await
}

/// Ends every session. Returns how many there were.
pub(crate) async fn end_all(conn: &Connection) -> laravel::Result<u64> {
    conn.table(TABLE).delete().await
}

/// Deletes sessions past their absolute limit.
pub(crate) async fn purge_expired(conn: &Connection, now: i64) -> laravel::Result<u64> {
    conn.table(TABLE)
        .filter(col("expires_at").le(now))
        .delete()
        .await
}

/// The live sessions, oldest first.
pub(crate) async fn list(conn: &Connection, now: i64, idle: i64) -> laravel::Result<Vec<Listed>> {
    let rows = conn
        .table(TABLE)
        .select(["operator", "created_at", "last_seen_at"])
        .filter(col("expires_at").gt(now))
        .filter(col("last_seen_at").gt(now.saturating_sub(idle)))
        .order_by(col("created_at").asc())
        .get::<(String, i64, i64)>()
        .await?;
    Ok(rows
        .into_iter()
        .map(|(operator, created_at, last_seen_at)| Listed {
            operator,
            created_at,
            last_seen_at,
        })
        .collect())
}
