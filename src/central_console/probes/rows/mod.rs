//! Work on one table of its own in the tenant's database: read, list, insert, update, delete, many
//! changes of one row, and a mix. Each runs for a chosen time with a chosen number at once; at the
//! end the rows and the counter must add up, so a lost change is found and not only a slow one.

mod step;
mod table;
mod work;

use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::central_console::demo;
use crate::central_console::state::query;
use crate::central_console::stats::{MAX_C, bounded, brief};

pub(in crate::central_console) use work::Work;

/// Rows a table can start with. More than [`OWN_ROWS`] only for tenants the demo made.
pub(in crate::central_console) const MAX_ROWS: usize = 200_000;
/// Rows the table of an application's own tenant starts with at most.
pub(in crate::central_console) const OWN_ROWS: usize = 1_000;
/// The longest one operation may run inside a request, in seconds.
pub(in crate::central_console) const MAX_SECONDS: usize = 20;

/// `POST /probe/rows-fill?rows=`: makes the table and adds rows until it has that many, for a few
/// seconds at a time. `{tenant, rows, wanted}`; the runner asks again while rows are missing.
pub(in crate::central_console) async fn fill(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let most = if demo::owns(&probe.id).await {
        MAX_ROWS
    } else {
        OWN_ROWS
    };
    let wanted = bounded(query(&request, "rows"), OWN_ROWS, most);
    table::create().await?;
    let rows = table::fill(&probe.id, wanted).await?;
    Ok(Json(
        json!({ "tenant": probe.id, "rows": rows, "wanted": wanted }),
    ))
}

/// `POST /probe/rows-work?op=&c=&seconds=`: one kind of work, with its check at the end.
pub(in crate::central_console) async fn work(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let Some(work) = query(&request, "op").and_then(Work::parse) else {
        return Err(laravel::abort_with(404, "Not Found"));
    };
    let c = bounded(query(&request, "c"), 16, MAX_C);
    let seconds = bounded(query(&request, "seconds"), 3, MAX_SECONDS);
    let mut row = work::run(&probe.id, work, c, seconds as u64).await?;
    row["tenant"] = json!(probe.id);
    row["engine"] = json!(probe.engine);
    Ok(Json(row))
}

/// `POST /probe/rows-drop`: removes the table.
pub(in crate::central_console) async fn drop(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let problem = table::remove().await.err().map(brief);
    Ok(Json(
        json!({ "tenant": probe.id, "dropped": problem.is_none(), "problem": problem }),
    ))
}
