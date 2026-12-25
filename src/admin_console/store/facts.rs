//! `tenancy_admin_facts`: what the last check found about each tenant's database.

use std::collections::HashMap;

use laravel::db::{Connection, Values, col};

const TABLE: &str = "tenancy_admin_facts";
const COLUMNS: [&str; 7] = [
    "tenant_id",
    "engine",
    "size_bytes",
    "tables",
    "pending",
    "problem",
    "checked_at",
];

/// One tenant's stored facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) tenant_id: String,
    pub(crate) engine: String,
    pub(crate) size_bytes: Option<i64>,
    pub(crate) tables: Option<i64>,
    pub(crate) pending: Option<i64>,
    /// Why the database could not be read, in the words pages show.
    pub(crate) problem: Option<String>,
    pub(crate) checked_at: i64,
}

type Columns = (
    String,
    String,
    Option<i64>,
    // `tables` and `pending` are 32-bit columns, which PostgreSQL does not widen.
    Option<i32>,
    Option<i32>,
    Option<String>,
    i64,
);

fn facts(columns: Columns) -> Facts {
    let (tenant_id, engine, size_bytes, tables, pending, problem, checked_at) = columns;
    Facts {
        tenant_id,
        engine,
        size_bytes,
        tables: tables.map(i64::from),
        pending: pending.map(i64::from),
        problem,
        checked_at,
    }
}

/// Stores the facts in place of the tenant's earlier ones.
pub(crate) async fn save(conn: &Connection, facts: &Facts) -> laravel::Result<()> {
    conn.transaction(async |_| {
        conn.table(TABLE)
            .filter(col("tenant_id").eq(facts.tenant_id.as_str()))
            .delete()
            .await?;
        let row = Values::new()
            .set("tenant_id", facts.tenant_id.as_str())
            .set("engine", facts.engine.as_str())
            .set("size_bytes", facts.size_bytes)
            .set("tables", facts.tables)
            .set("pending", facts.pending)
            .set("problem", facts.problem.as_deref())
            .set("checked_at", facts.checked_at);
        conn.table(TABLE).insert(row).await?;
        Ok(())
    })
    .await
}

/// The facts of one tenant.
pub(crate) async fn find(conn: &Connection, id: &str) -> laravel::Result<Option<Facts>> {
    Ok(conn
        .table(TABLE)
        .select(COLUMNS)
        .filter(col("tenant_id").eq(id))
        .first::<Columns>()
        .await?
        .map(facts))
}

/// The facts of these tenants, by id.
pub(crate) async fn for_ids(
    conn: &Connection,
    ids: &[String],
) -> laravel::Result<HashMap<String, Facts>> {
    Ok(conn
        .table(TABLE)
        .select(COLUMNS)
        .filter(col("tenant_id").is_in(ids.to_vec()))
        .get::<Columns>()
        .await?
        .into_iter()
        .map(facts)
        .map(|facts| (facts.tenant_id.clone(), facts))
        .collect())
}
