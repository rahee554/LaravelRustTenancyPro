//! What the tenant's connection has open, asked of the database itself, and the read, write and
//! mixed workloads of the database comparison.

use laravel::db::{self, Connection};
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::central_console::budget::{self, IN_REQUEST};
use crate::central_console::directory::ConsoleEngine;
use crate::central_console::fixtures::{LOAD, trim};
use crate::central_console::state::query;
use crate::central_console::stats::{self, MAX_C, MAX_N, bounded, brief};

/// The name of the open database: the SQLite file name without its folder, or the schema or
/// database name on a server.
pub(in crate::central_console) async fn open_database(
    conn: &Connection,
) -> laravel::Result<String> {
    match ConsoleEngine::of(conn.driver()) {
        ConsoleEngine::MySql => Ok(db::query!(conn, "SELECT DATABASE()")
            .scalar::<String>()
            .await?
            .unwrap_or_default()),
        ConsoleEngine::Postgres => Ok(db::query!(conn, "SELECT current_database()::text")
            .scalar::<String>()
            .await?
            .unwrap_or_default()),
        ConsoleEngine::Sqlite => {
            for row in db::query!(conn, "PRAGMA database_list").select().await? {
                if row.try_get::<String>("name")? == "main" {
                    let file: String = row.try_get("file")?;
                    let name = std::path::Path::new(&file).file_name();
                    return Ok(name.map_or(String::new(), |f| f.to_string_lossy().into_owned()));
                }
            }
            Ok(String::new())
        }
    }
}

/// The name [`open_database`] must report for a tenant whose record says `name`.
pub(in crate::central_console) fn expected_database(engine: ConsoleEngine, name: &str) -> String {
    match engine {
        ConsoleEngine::Sqlite => format!("{name}.sqlite"),
        _ => name.to_owned(),
    }
}

/// How many of the crate's central tables the tenant's connection sees (must be 0).
/// `tenancy_maintenance` and `tenant_seed_ledger` exist only in a central database.
pub(super) async fn central_tables(conn: &Connection) -> laravel::Result<i64> {
    let count = match ConsoleEngine::of(conn.driver()) {
        ConsoleEngine::MySql => db::query!(
            conn,
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_name IN ('tenancy_maintenance', 'tenant_seed_ledger')"
        )
        .scalar::<i64>()
        .await?,
        ConsoleEngine::Postgres => db::query!(
            conn,
            "SELECT COUNT(*) FROM pg_catalog.pg_class WHERE relkind = 'r' AND relname IN ('tenancy_maintenance', 'tenant_seed_ledger')"
        )
        .scalar::<i64>()
        .await?,
        ConsoleEngine::Sqlite => db::query!(
            conn,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('tenancy_maintenance', 'tenant_seed_ledger')"
        )
        .scalar::<i64>()
        .await?,
    };
    Ok(count.unwrap_or(0))
}

/// One operation of a workload: whether it was a write, its time and whether it answered right.
struct Op {
    write: bool,
    ms: f64,
    right: Result<bool, String>,
}

async fn write(tenant: &str, index: usize) -> laravel::Result<bool> {
    let payload = format!("console-{index}");
    db::query!(
        "INSERT INTO tenancy_pro_console_load (tenant_id, payload) VALUES ({tenant}, {payload})"
    )
    .statement()
    .await?;
    Ok(true)
}

async fn read(tenant: &str) -> laravel::Result<bool> {
    let row = db::query!("SELECT tenant_id FROM tenancy_pro_console_load ORDER BY id DESC LIMIT 1")
        .scalar::<String>()
        .await?;
    Ok(row.as_deref() == Some(tenant))
}

/// `POST /probe/database?mode=read|write|mixed&n=&c=`: one round of a workload in this tenant's
/// scope, with reads and writes timed apart.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let n = bounded(query(&request, "n"), 100, MAX_N);
    let c = bounded(query(&request, "c"), 4, MAX_C);
    let mode = query(&request, "mode").unwrap_or("mixed").to_owned();
    let tenant = probe.id.as_str();
    // A read needs a row to find, also in a new database.
    write(tenant, 0).await?;
    let mode = mode.as_str();
    let batch = budget::run(n, c, IN_REQUEST, None, move |i| async move {
        let writes = match mode {
            "read" => false,
            "write" => true,
            _ => i % 2 == 0,
        };
        let began = std::time::Instant::now();
        let done = if writes {
            write(tenant, i).await
        } else {
            read(tenant).await
        };
        Op {
            write: writes,
            ms: began.elapsed().as_secs_f64() * 1000.0,
            right: done.map_err(brief),
        }
    })
    .await;
    trim(LOAD).await?;
    Ok(Json(summary(&probe.id, &batch)))
}

fn summary(tenant: &str, batch: &budget::Batch<Op>) -> Value {
    let of = |write: bool| -> Vec<f64> {
        let right = batch.results.iter().filter(|op| op.write == write);
        right
            .filter(|op| op.right.is_ok())
            .map(|op| op.ms)
            .collect()
    };
    let (reads, writes) = (of(false), of(true));
    let errors: Vec<&String> = batch
        .results
        .iter()
        .filter_map(|op| op.right.as_ref().err())
        .collect();
    let wrong = batch
        .results
        .iter()
        .filter(|op| op.right == Ok(false))
        .count();
    let all: Vec<f64> = batch.results.iter().map(|op| op.ms).collect();
    let mut row = json!({
        "tenant": tenant,
        "errors": errors.len(),
        "wrong_tenant": wrong,
        "first_error": errors.first(),
        "passed": budget::passed(batch.done(), errors.len(), wrong),
        "ops_per_sec": stats::ops_per_sec(batch.done(), batch.total_ms),
        "latency_ms": stats::latency(&all),
        "samples_ms": all.iter().map(|ms| stats::round(*ms)).collect::<Vec<_>>(),
        "reads": stats::kind(&reads, batch.total_ms),
        "writes": stats::kind(&writes, batch.total_ms),
    });
    batch.describe(&mut row, Some(writes.len()));
    row
}
