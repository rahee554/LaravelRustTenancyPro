//! `tenancy_admin_jobs` and `tenancy_admin_job_items`. A target's `active_key` is unique, so one
//! item at a time may work on it.

use laravel::db::{Connection, Values, col};

mod item;
mod lost;

pub(crate) use item::{ItemRow, end_item, items, progress, start_item};
pub(crate) use lost::{abandon, expire};
// On its own only for the test of a heartbeat that arrives late.
#[cfg(all(test, feature = "sqlite"))]
pub(crate) use lost::interrupt;

const JOBS: &str = "tenancy_admin_jobs";
const ITEMS: &str = "tenancy_admin_job_items";

/// Rows of the job list per page.
pub(crate) const PAGE_SIZE: u64 = 50;
/// A running job whose heartbeat is older than this was lost.
pub(crate) const STALE_AFTER: i64 = 60;

pub(crate) const QUEUED: &str = "queued";
pub(crate) const RUNNING: &str = "running";
pub(crate) const DONE: &str = "done";
pub(crate) const FAILED: &str = "failed";
pub(crate) const SKIPPED: &str = "skipped";
pub(crate) const CANCELLED: &str = "cancelled";
pub(crate) const INTERRUPTED: &str = "interrupted";

/// Whether the job or item has not ended.
pub(crate) fn is_open(status: &str) -> bool {
    status == QUEUED || status == RUNNING
}

#[derive(Debug)]
pub(crate) struct JobRow {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) actor: String,
    pub(crate) status: String,
    pub(crate) options: String,
    pub(crate) stop_on_failure: bool,
    pub(crate) cancel_at: Option<i64>,
    pub(crate) created_at: i64,
    pub(crate) finished_at: Option<i64>,
}

const JOB_COLUMNS: [&str; 9] = [
    "id",
    "kind",
    "actor",
    "status",
    "options",
    "stop_on_failure",
    "cancel_at",
    "created_at",
    "finished_at",
];

type JobColumns = (
    String,
    String,
    String,
    String,
    String,
    bool,
    Option<i64>,
    i64,
    Option<i64>,
);

fn job(columns: JobColumns) -> JobRow {
    let (id, kind, actor, status, options, stop_on_failure, cancel_at, created_at, finished_at) =
        columns;
    JobRow {
        id,
        kind,
        actor,
        status,
        options,
        stop_on_failure,
        cancel_at,
        created_at,
        finished_at,
    }
}

/// A job to store.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NewJob<'a> {
    pub(crate) id: &'a str,
    pub(crate) request_key: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) options: &'a str,
    pub(crate) stop_on_failure: bool,
    pub(crate) now: i64,
}

/// Stores the job and one item per target. A target in `busy` is stored as skipped. Call inside
/// a transaction.
pub(crate) async fn insert(
    conn: &Connection,
    new: &NewJob<'_>,
    targets: &[String],
    busy: &[String],
) -> laravel::Result<()> {
    let row = Values::new()
        .set("id", new.id)
        .set("request_key", new.request_key)
        .set("kind", new.kind)
        .set("actor", new.actor)
        .set("status", QUEUED)
        .set("options", new.options)
        .set("stop_on_failure", new.stop_on_failure)
        .set("cancel_at", None::<i64>)
        .set("heartbeat_at", new.now)
        .set("created_at", new.now)
        .set("finished_at", None::<i64>);
    conn.table(JOBS).insert(row).await?;
    for (position, target) in (0_i64..).zip(targets) {
        let skipped = busy.contains(target);
        let (status, message) = if skipped {
            (SKIPPED, "Another job is working on this tenant.")
        } else {
            (QUEUED, "")
        };
        let row = Values::new()
            .set("job_id", new.id)
            .set("position", position)
            .set("target", target.as_str())
            .set("active_key", (!skipped).then_some(target.as_str()))
            .set("status", status)
            .set("message", message)
            .set("started_at", None::<i64>)
            .set("finished_at", None::<i64>);
        conn.table(ITEMS).insert(row).await?;
    }
    Ok(())
}

/// The job a form with this key already started.
pub(crate) async fn by_request(conn: &Connection, key: &str) -> laravel::Result<Option<String>> {
    let row = conn
        .table(JOBS)
        .select(["id"])
        .filter(col("request_key").eq(key))
        .use_write_connection()
        .first::<(String,)>()
        .await?;
    Ok(row.map(|(id,)| id))
}

/// The job that is working on `target`.
pub(crate) async fn holder(conn: &Connection, target: &str) -> laravel::Result<Option<String>> {
    let row = conn
        .table(ITEMS)
        .select(["job_id"])
        .filter(col("active_key").eq(target))
        .use_write_connection()
        .first::<(String,)>()
        .await?;
    Ok(row.map(|(id,)| id))
}

pub(crate) async fn find(conn: &Connection, id: &str) -> laravel::Result<Option<JobRow>> {
    Ok(conn
        .table(JOBS)
        .select(JOB_COLUMNS)
        .filter(col("id").eq(id))
        .use_write_connection()
        .first::<JobColumns>()
        .await?
        .map(job))
}

/// One page of jobs, newest first, and how many there are.
pub(crate) async fn recent(conn: &Connection, page: u64) -> laravel::Result<(Vec<JobRow>, u64)> {
    let total = conn.table(JOBS).count().await?;
    let rows = conn
        .table(JOBS)
        .select(JOB_COLUMNS)
        .order_by(col("created_at").desc())
        .for_page(page, PAGE_SIZE)
        .get::<JobColumns>()
        .await?;
    Ok((rows.into_iter().map(job).collect(), total))
}

/// Marks a queued job as running. False when it is no longer queued.
pub(crate) async fn begin(conn: &Connection, id: &str, now: i64) -> laravel::Result<bool> {
    let changed = conn
        .table(JOBS)
        .filter(col("id").eq(id))
        .filter(col("status").eq(QUEUED))
        .update(
            Values::new()
                .set("status", RUNNING)
                .set("heartbeat_at", now),
        )
        .await?;
    Ok(changed == 1)
}

pub(crate) async fn beat(conn: &Connection, id: &str, now: i64) -> laravel::Result<()> {
    conn.table(JOBS)
        .filter(col("id").eq(id))
        .filter(col("status").eq(RUNNING))
        .update(Values::new().set("heartbeat_at", now))
        .await?;
    Ok(())
}

/// Asks a job that has not ended to stop. False when it has ended or was asked before.
pub(crate) async fn cancel(conn: &Connection, id: &str, now: i64) -> laravel::Result<bool> {
    let changed = conn
        .table(JOBS)
        .filter(col("id").eq(id))
        .filter(col("status").is_in(vec![QUEUED, RUNNING]))
        .filter(col("cancel_at").is_null())
        .update(Values::new().set("cancel_at", now))
        .await?;
    Ok(changed == 1)
}

/// Ends a job that has not ended.
pub(crate) async fn end(
    conn: &Connection,
    id: &str,
    status: &str,
    now: i64,
) -> laravel::Result<()> {
    let values = Values::new().set("status", status).set("finished_at", now);
    conn.table(JOBS)
        .filter(col("id").eq(id))
        .filter(col("status").is_in(vec![QUEUED, RUNNING]))
        .update(values)
        .await?;
    Ok(())
}
