//! One item of a job: a target, its state and what it last said.

use laravel::db::{Connection, Values, col};

use super::{ITEMS, QUEUED, RUNNING};

#[derive(Debug)]
pub(crate) struct ItemRow {
    pub(crate) position: i32,
    pub(crate) target: String,
    pub(crate) status: String,
    pub(crate) message: String,
}

/// The items in the order they run.
pub(crate) async fn items(conn: &Connection, id: &str) -> laravel::Result<Vec<ItemRow>> {
    let rows = conn
        .table(ITEMS)
        .select(["position", "target", "status", "message"])
        .filter(col("job_id").eq(id))
        .order_by(col("position").asc())
        .use_write_connection()
        .get::<(i32, String, String, String)>()
        .await?;
    Ok(rows
        .into_iter()
        .map(|(position, target, status, message)| ItemRow {
            position,
            target,
            status,
            message,
        })
        .collect())
}

pub(crate) async fn start_item(
    conn: &Connection,
    id: &str,
    position: i32,
    now: i64,
) -> laravel::Result<bool> {
    let values = Values::new().set("status", RUNNING).set("started_at", now);
    let changed = conn
        .table(ITEMS)
        .filter(col("job_id").eq(id))
        .filter(col("position").eq(position))
        .filter(col("status").eq(QUEUED))
        .update(values)
        .await?;
    Ok(changed == 1)
}

/// What a running item is doing now. `message` is already safe and short.
pub(crate) async fn progress(
    conn: &Connection,
    id: &str,
    position: i32,
    message: &str,
) -> laravel::Result<()> {
    conn.table(ITEMS)
        .filter(col("job_id").eq(id))
        .filter(col("position").eq(position))
        .filter(col("status").eq(RUNNING))
        .update(Values::new().set("message", message))
        .await?;
    Ok(())
}

/// Ends an item and frees its target.
pub(crate) async fn end_item(
    conn: &Connection,
    id: &str,
    position: i32,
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
        .filter(col("position").eq(position))
        .filter(col("status").is_in(vec![QUEUED, RUNNING]))
        .update(values)
        .await?;
    Ok(())
}
