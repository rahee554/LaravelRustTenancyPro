//! Jobs that will not finish: lost with their process, or never launched.

use laravel::db::{Connection, Values, col};

use super::{FAILED, INTERRUPTED, ITEMS, JOBS, QUEUED, RUNNING, STALE_AFTER, end};

/// Marks jobs whose process is gone as interrupted and frees their targets.
pub(crate) async fn expire(conn: &Connection, now: i64) -> laravel::Result<()> {
    let limit = now.saturating_sub(STALE_AFTER);
    let lost = conn
        .table(JOBS)
        .select(["id"])
        .filter(col("status").is_in(vec![QUEUED, RUNNING]))
        .filter(col("heartbeat_at").lt(limit))
        .use_write_connection()
        .get::<(String,)>()
        .await?;
    for (id,) in lost {
        interrupt(conn, &id, limit, now).await?;
    }
    Ok(())
}

/// Interrupts one job if its heartbeat is still older than `limit`: it may have written one
/// since it was listed. False when it did, or has ended.
pub(crate) async fn interrupt(
    conn: &Connection,
    id: &str,
    limit: i64,
    now: i64,
) -> laravel::Result<bool> {
    conn.transaction(async |_| {
        let values = Values::new()
            .set("status", INTERRUPTED)
            .set("finished_at", now);
        let changed = conn
            .table(JOBS)
            .filter(col("id").eq(id))
            .filter(col("status").is_in(vec![QUEUED, RUNNING]))
            .filter(col("heartbeat_at").lt(limit))
            .update(values)
            .await?;
        if changed == 1 {
            free_items(conn, id, INTERRUPTED, "", now).await?;
        }
        Ok(changed == 1)
    })
    .await
}

/// Ends a job that could not be started, and only that one. Call inside a transaction.
pub(crate) async fn abandon(
    conn: &Connection,
    id: &str,
    message: &str,
    now: i64,
) -> laravel::Result<()> {
    free_items(conn, id, FAILED, message, now).await?;
    end(conn, id, FAILED, now).await
}

/// Ends the job's open items and frees their targets.
async fn free_items(
    conn: &Connection,
    id: &str,
    status: &str,
    message: &str,
    now: i64,
) -> laravel::Result<()> {
    let values = Values::new()
        .set("status", status)
        .set("message", message)
        .set("active_key", None::<&str>)
        .set("finished_at", now);
    conn.table(ITEMS)
        .filter(col("job_id").eq(id))
        .filter(col("status").is_in(vec![QUEUED, RUNNING]))
        .update(values)
        .await?;
    Ok(())
}
