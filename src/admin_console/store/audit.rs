//! `tenancy_admin_audit`: append and read only. Each row is also logged with the target
//! `tenancy_pro::admin_audit`, so it can be copied off the server.

use laravel::db::{Connection, Values, col};

use crate::admin_console::text::safe_text;
use crate::logging::Redactor;

const TABLE: &str = "tenancy_admin_audit";

/// Rows per page.
pub(crate) const PAGE_SIZE: u64 = 100;

/// How an audited action went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Started,
    Done,
    Failed,
    Refused,
}

impl Outcome {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Refused => "refused",
        }
    }
}

/// What to record. No field ever holds a selector, a verifier, a code or a session id.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry<'a> {
    pub(crate) at: i64,
    /// The operator, or `cli` for a console command.
    pub(crate) actor: &'a str,
    pub(crate) ip: &'a str,
    pub(crate) action: &'a str,
    pub(crate) target: &'a str,
    pub(crate) outcome: Outcome,
    pub(crate) job_id: Option<&'a str>,
    pub(crate) detail: &'a str,
}

/// A stored row.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) id: i64,
    pub(crate) at: i64,
    pub(crate) actor: String,
    pub(crate) ip: String,
    pub(crate) action: String,
    pub(crate) target: String,
    pub(crate) outcome: String,
    pub(crate) job_id: Option<String>,
    pub(crate) detail: String,
}

type Columns = (
    i64,
    i64,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
);

/// Adds a row. Every text is redacted, kept to one line and cut to its column. A caller that
/// cannot record an action must not perform it.
pub(crate) async fn append(
    conn: &Connection,
    entry: &Entry<'_>,
    redactor: &Redactor,
) -> laravel::Result<()> {
    let actor = safe_text(entry.actor, redactor, 64);
    let ip = safe_text(entry.ip, redactor, 45);
    let action = safe_text(entry.action, redactor, 40);
    let target = safe_text(entry.target, redactor, 80);
    let detail = safe_text(entry.detail, redactor, 500);
    let job_id = entry.job_id.map(|id| safe_text(id, redactor, 26));
    let outcome = entry.outcome.as_str();
    let row = Values::new()
        .set("at", entry.at)
        .set("actor", actor.as_str())
        .set("ip", ip.as_str())
        .set("action", action.as_str())
        .set("target", target.as_str())
        .set("outcome", outcome)
        .set("job_id", job_id.as_deref())
        .set("detail", detail.as_str());
    conn.table(TABLE).insert(row).await?;
    tracing::info!(
        target: "tenancy_pro::admin_audit",
        at = entry.at,
        actor = %actor,
        ip = %ip,
        action = %action,
        target_name = %target,
        outcome,
        job_id = job_id.as_deref().unwrap_or(""),
        detail = %detail,
        "admin console"
    );
    Ok(())
}

/// Up to [`PAGE_SIZE`] rows, newest first, older than the row `before`, optionally of one target
/// or one actor.
pub(crate) async fn page(
    conn: &Connection,
    before: Option<i64>,
    target: Option<&str>,
    actor: Option<&str>,
) -> laravel::Result<Vec<Record>> {
    let rows = conn
        .table(TABLE)
        .select([
            "id", "at", "actor", "ip", "action", "target", "outcome", "job_id", "detail",
        ])
        .when_some(before, |query, id| query.filter(col("id").lt(id)))
        .when_some(target.map(str::to_owned), |query, target| {
            query.filter(col("target").eq(target))
        })
        .when_some(actor.map(str::to_owned), |query, actor| {
            query.filter(col("actor").eq(actor))
        })
        .order_by(col("id").desc())
        .limit(PAGE_SIZE)
        .get::<Columns>()
        .await?;
    Ok(rows.into_iter().map(record).collect())
}

fn record(columns: Columns) -> Record {
    let (id, at, actor, ip, action, target, outcome, job_id, detail) = columns;
    Record {
        id,
        at,
        actor,
        ip,
        action,
        target,
        outcome,
        job_id,
        detail,
    }
}
