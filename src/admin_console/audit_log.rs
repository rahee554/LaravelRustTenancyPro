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

/// The rows of a change of the module rules by the command, in the console's words. A row before
/// the change, or the change is not made; and one after it.
pub(crate) struct RulesLog<'a> {
    conn: Option<Connection>,
    /// `cli` and the name that was given, so that nobody passes for a signed-in operator.
    actor: String,
    /// One row each: a detail is cut at 500 characters.
    changes: &'a [String],
}

impl<'a> RulesLog<'a> {
    /// No rows while the console's tables are not there: the rules cannot be saved then either.
    pub(crate) async fn open(by: &str, changes: &'a [String]) -> laravel::Result<Self> {
        let conn = super::central()?;
        let there = conn.schema().has_table("tenancy_admin_audit").await?;
        let log = Self {
            conn: there.then_some(conn),
            actor: format!("cli {by}"),
            changes,
        };
        log.write(Outcome::Started).await?;
        Ok(log)
    }

    /// The change is made or refused: a lost row must not say otherwise.
    pub(crate) async fn close(self, saved: bool) {
        let outcome = if saved {
            Outcome::Done
        } else {
            Outcome::Failed
        };
        if let Err(error) = self.write(outcome).await {
            log_failure("audit", &error);
        }
    }

    async fn write(&self, outcome: Outcome) -> laravel::Result<()> {
        let Some(conn) = &self.conn else {
            return Ok(());
        };
        let same = ["the same rules again".to_owned()];
        let rows = if self.changes.is_empty() {
            &same[..]
        } else {
            self.changes
        };
        for detail in rows {
            let entry = Entry {
                at: super::now(),
                actor: &self.actor,
                ip: "",
                action: "module.rules",
                target: "all",
                outcome,
                job_id: None,
                detail,
            };
            audit::append(conn, &entry, &Redactor::default()).await?;
        }
        Ok(())
    }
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
