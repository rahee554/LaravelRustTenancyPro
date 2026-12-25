//! `tenancy_sign_ins`, in the central database: the one-time tokens, and for an impersonation also
//! its start and its end. The queries go through the framework's query builder, so they are the
//! same on MySQL, MariaDB, PostgreSQL and SQLite.

use laravel::db::{Connection, Values, col};

use crate::impersonation::{Purpose, StoredToken};
use crate::tenant::TenantId;

const TABLE: &str = "tenancy_sign_ins";

/// A token nobody used is kept this long after it expired, in seconds, so a late click still finds
/// "expired" in the log instead of "unknown".
const KEEP_UNUSED: i64 = 3600;

const COLUMNS: [&str; 13] = [
    "selector",
    "verifier_hash",
    "purpose",
    "tenant_id",
    "tenant_identity",
    "user_id",
    "guard",
    "redirect_path",
    "started_by",
    "expires_at",
    "consumed_at",
    "session_ends_at",
    "ended_at",
];

type Columns = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    i64,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

/// One stored sign-in.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) token: StoredToken,
    /// When the impersonated session is over at the latest. `None` until used, and for a handoff.
    pub(crate) session_ends_at: Option<i64>,
    /// When the impersonation was ended, if it was ended before its limit.
    pub(crate) ended_at: Option<i64>,
}

impl From<Columns> for Row {
    fn from(c: Columns) -> Self {
        Self {
            token: StoredToken {
                selector: c.0,
                verifier_hash: c.1,
                purpose: c.2,
                tenant_id: c.3,
                tenant_identity: c.4,
                user_id: c.5,
                guard: c.6,
                redirect_path: c.7,
                started_by: c.8,
                expires_at: c.9,
                consumed_at: c.10,
            },
            session_ends_at: c.11,
            ended_at: c.12,
        }
    }
}

/// Stores a new token, and deletes old ones that were never used. A used row is never deleted.
pub(crate) async fn insert(
    conn: &Connection,
    token: &StoredToken,
    now: i64,
) -> laravel::Result<()> {
    conn.table(TABLE)
        .filter(col("consumed_at").is_null())
        .filter(col("expires_at").lt(now.saturating_sub(KEEP_UNUSED)))
        .delete()
        .await?;
    let row = Values::new()
        .set("selector", token.selector.as_str())
        .set("verifier_hash", token.verifier_hash.as_str())
        .set("purpose", token.purpose.as_str())
        .set("tenant_id", token.tenant_id.as_str())
        .set("tenant_identity", token.tenant_identity.as_deref())
        .set("user_id", token.user_id.as_str())
        .set("guard", token.guard.as_str())
        .set("redirect_path", token.redirect_path.as_str())
        .set("started_by", token.started_by.as_str())
        .set("issued_at", now)
        .set("expires_at", token.expires_at);
    conn.table(TABLE).insert(row).await?;
    Ok(())
}

/// The row with this selector, used or not, read on the writer.
pub(crate) async fn find(conn: &Connection, selector: &str) -> laravel::Result<Option<Row>> {
    let row = conn
        .table(TABLE)
        .select(COLUMNS)
        .filter(col("selector").eq(selector))
        .use_write_connection()
        .first::<Columns>()
        .await?;
    Ok(row.map(Row::from))
}

/// Uses the token up. True for exactly one caller: the update only matches a row that is unused,
/// not expired, and for this tenant, user and purpose. It runs in a transaction because outside one
/// the framework may send it again after a lost connection.
pub(crate) async fn mark_used(
    conn: &Connection,
    token: &StoredToken,
    now: i64,
    session_ends_at: Option<i64>,
) -> laravel::Result<bool> {
    let changed = conn
        .transaction(async |_| {
            conn.table(TABLE)
                .filter(col("selector").eq(token.selector.as_str()))
                .filter(col("tenant_id").eq(token.tenant_id.as_str()))
                .filter(col("user_id").eq(token.user_id.as_str()))
                .filter(col("purpose").eq(token.purpose.as_str()))
                .filter(col("consumed_at").is_null())
                .filter(col("expires_at").gt(now))
                .update(
                    Values::new()
                        .set("consumed_at", now)
                        .set("session_ends_at", session_ends_at),
                )
                .await
        })
        .await?;
    Ok(changed == 1)
}

/// Records the end of a running impersonation of this tenant. True for exactly one caller; false
/// when there is none with this selector, or it was ended before.
pub(crate) async fn end(
    conn: &Connection,
    selector: &str,
    tenant: &TenantId,
    by: &str,
    now: i64,
) -> laravel::Result<bool> {
    let changed = conn
        .transaction(async |_| {
            conn.table(TABLE)
                .filter(col("selector").eq(selector))
                .filter(col("tenant_id").eq(tenant.as_str()))
                .filter(col("purpose").eq(Purpose::Impersonation.as_str()))
                .filter(col("consumed_at").is_not_null())
                .filter(col("ended_at").is_null())
                .update(Values::new().set("ended_at", now).set("ended_by", by))
                .await
        })
        .await?;
    Ok(changed == 1)
}

/// The impersonations of this tenant that still work at `now`, oldest first.
pub(crate) async fn live(
    conn: &Connection,
    tenant: &TenantId,
    now: i64,
) -> laravel::Result<Vec<Row>> {
    let rows = conn
        .table(TABLE)
        .select(COLUMNS)
        .filter(col("tenant_id").eq(tenant.as_str()))
        .filter(col("purpose").eq(Purpose::Impersonation.as_str()))
        .filter(col("ended_at").is_null())
        .filter(col("session_ends_at").gt(now))
        .order_by(col("consumed_at").asc())
        .use_write_connection()
        .get::<Columns>()
        .await?;
    Ok(rows.into_iter().map(Row::from).collect())
}
