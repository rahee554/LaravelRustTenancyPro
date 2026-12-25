//! Writing audit rows for requests and commands, and logging failures without secrets.

use laravel::db::{Connection, col};

use super::front::Arrival;
use super::store::audit::{self, Entry, Outcome};
use super::store::sign_ins::LINK_LIFETIME;
use super::text::safe_text;
use crate::logging::Redactor;

/// Records an action of a request. `target` is never a request path: a path may hold a selector.
pub(crate) async fn request(
    conn: &Connection,
    arrival: &Arrival,
    actor: &str,
    action: &str,
    target: &str,
    outcome: Outcome,
    detail: &str,
) -> laravel::Result<()> {
    let ip = arrival.client.to_string();
    let entry = Entry {
        at: arrival.now,
        actor,
        ip: &ip,
        action,
        target,
        outcome,
        job_id: None,
        detail,
    };
    audit::append(conn, &entry, &Redactor::default()).await
}

/// Records an action of a console command.
pub(crate) async fn command(conn: &Connection, action: &str, target: &str) -> laravel::Result<()> {
    by(conn, "cli", action, target).await
}

/// Records an action that did not come from a request to the console.
pub(crate) async fn by(
    conn: &Connection,
    actor: &str,
    action: &str,
    target: &str,
) -> laravel::Result<()> {
    let entry = Entry {
        at: super::now(),
        actor,
        ip: "",
        action,
        target,
        outcome: Outcome::Done,
        job_id: None,
        detail: "",
    };
    audit::append(conn, &entry, &Redactor::default()).await
}

/// Refusals written per operator within a link's lifetime. A link route answers without a
/// session, so its rows are bounded.
const LINK_REFUSALS: u64 = 5;

/// Whether another refusal on a link route may be written down.
pub(crate) async fn may_refuse(conn: &Connection, actor: &str, now: i64) -> laravel::Result<bool> {
    let written = conn
        .table("tenancy_admin_audit")
        .filter(col("action").eq("request.refused"))
        .filter(col("actor").eq(actor))
        .filter(col("at").gt(now.saturating_sub(LINK_LIFETIME)))
        .count()
        .await?;
    Ok(written < LINK_REFUSALS)
}

/// Logs a failure with URL user info and queries removed. The browser learns nothing of it.
pub(crate) fn log_failure(place: &str, error: &laravel::Error) {
    let message = safe_text(&error.to_string(), &Redactor::default(), 500);
    tracing::error!(place, error = %message, "admin console");
}
