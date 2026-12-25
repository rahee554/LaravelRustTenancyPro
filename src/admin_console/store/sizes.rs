//! `tenancy_admin_sizes` (one measurement per tenant and day) and `tenancy_admin_size_latest`
//! (the newest state of each tenant).

use std::collections::HashMap;

use laravel::db::{Connection, Values, col};

use crate::admin_console::sizes::change::Point;

const HISTORY: &str = "tenancy_admin_sizes";
const LATEST: &str = "tenancy_admin_size_latest";
/// The engine column of a tenant of the shared database.
pub(crate) const SHARED: &str = "shared";

const COLUMNS: [&str; 16] = [
    "tenant_id",
    "engine",
    "tried_at",
    "problem",
    "taken_at",
    "total_bytes",
    "data_bytes",
    "index_bytes",
    "tables",
    "row_estimate",
    "previous_bytes",
    "previous_at",
    "week_bytes",
    "week_at",
    "month_bytes",
    "month_at",
];

/// The newest state of one tenant. `total`, `taken_at` and the parts are those of the last
/// measurement that worked; `problem` says why a later try did not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Latest {
    pub(crate) tenant_id: String,
    pub(crate) engine: Option<String>,
    pub(crate) tried_at: i64,
    pub(crate) problem: Option<String>,
    pub(crate) taken_at: Option<i64>,
    pub(crate) total: Option<i64>,
    pub(crate) data: Option<i64>,
    pub(crate) index: Option<i64>,
    pub(crate) tables: Option<i64>,
    pub(crate) rows: Option<i64>,
    /// The measurement before this one.
    pub(crate) previous: Option<Point>,
    /// The newest one at least 7 days older.
    pub(crate) week: Option<Point>,
    /// The newest one at least 30 days older.
    pub(crate) month: Option<Point>,
}

impl Latest {
    pub(crate) fn is_shared(&self) -> bool {
        self.engine.as_deref() == Some(SHARED)
    }

    /// The size and when it was taken.
    pub(crate) fn point(&self) -> Option<Point> {
        Point::of(self.total, self.taken_at)
    }
}

type Columns = (
    String,
    Option<String>,
    i64,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

fn latest(c: Columns) -> Latest {
    Latest {
        tenant_id: c.0,
        engine: c.1,
        tried_at: c.2,
        problem: c.3,
        taken_at: c.4,
        total: c.5,
        data: c.6,
        index: c.7,
        tables: c.8,
        rows: c.9,
        previous: Point::of(c.10, c.11),
        week: Point::of(c.12, c.13),
        month: Point::of(c.14, c.15),
    }
}

pub(crate) async fn find(conn: &Connection, id: &str) -> laravel::Result<Option<Latest>> {
    Ok(conn
        .table(LATEST)
        .select(COLUMNS)
        .filter(col("tenant_id").eq(id))
        .first::<Columns>()
        .await?
        .map(latest))
}

/// Every tenant's newest state, by id.
pub(crate) async fn all(conn: &Connection) -> laravel::Result<HashMap<String, Latest>> {
    Ok(conn
        .table(LATEST)
        .select(COLUMNS)
        .get::<Columns>()
        .await?
        .into_iter()
        .map(latest)
        .map(|row| (row.tenant_id.clone(), row))
        .collect())
}

/// The newest measurement of the tenant on or before `day`.
pub(crate) async fn at_or_before(
    conn: &Connection,
    id: &str,
    day: i64,
) -> laravel::Result<Option<Point>> {
    Ok(conn
        .table(HISTORY)
        .select(["total_bytes", "taken_at"])
        .filter(col("tenant_id").eq(id))
        .filter(col("day").le(day))
        .order_by(col("day").desc())
        .first::<(i64, i64)>()
        .await?
        .map(|(bytes, at)| Point { bytes, at }))
}

/// Puts `row` in place of the tenant's state and, when `day` is given, of that day's
/// measurement.
pub(crate) async fn save(conn: &Connection, row: &Latest, day: Option<i64>) -> laravel::Result<()> {
    // Tried again after a deadlock with another run.
    conn.transaction_with_attempts(3, async |_| {
        let id = row.tenant_id.as_str();
        if let (Some(day), Some(point)) = (day, row.point()) {
            conn.table(HISTORY)
                .filter(col("tenant_id").eq(id))
                .filter(col("day").eq(day))
                .delete()
                .await?;
            let measured = Values::new()
                .set("tenant_id", id)
                .set("day", day)
                .set("taken_at", point.at)
                .set("total_bytes", point.bytes)
                .set("data_bytes", row.data)
                .set("index_bytes", row.index)
                .set("tables", row.tables.unwrap_or(0))
                .set("row_estimate", row.rows);
            conn.table(HISTORY).insert(measured).await?;
        }
        conn.table(LATEST)
            .filter(col("tenant_id").eq(id))
            .delete()
            .await?;
        let values = Values::new()
            .set("tenant_id", id)
            .set("engine", row.engine.as_deref())
            .set("tried_at", row.tried_at)
            .set("problem", row.problem.as_deref())
            .set("taken_at", row.taken_at)
            .set("total_bytes", row.total)
            .set("data_bytes", row.data)
            .set("index_bytes", row.index)
            .set("tables", row.tables)
            .set("row_estimate", row.rows)
            .set("previous_bytes", row.previous.map(|p| p.bytes))
            .set("previous_at", row.previous.map(|p| p.at))
            .set("week_bytes", row.week.map(|p| p.bytes))
            .set("week_at", row.week.map(|p| p.at))
            .set("month_bytes", row.month.map(|p| p.bytes))
            .set("month_at", row.month.map(|p| p.at));
        conn.table(LATEST).insert(values).await?;
        Ok(())
    })
    .await
}

/// Removes a tenant's measurements.
pub(crate) async fn forget(conn: &Connection, id: &str) -> laravel::Result<()> {
    for table in [HISTORY, LATEST] {
        conn.table(table)
            .filter(col("tenant_id").eq(id))
            .delete()
            .await?;
    }
    Ok(())
}

/// Removes the daily measurements of days before `day`. The newest state of a tenant stays.
pub(crate) async fn prune(conn: &Connection, day: i64) -> laravel::Result<u64> {
    conn.table(HISTORY)
        .filter(col("day").lt(day))
        .delete()
        .await
}
