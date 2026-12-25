//! Runs the row work (`probes::rows`) on one tenant or on all of them together: fills the tables,
//! does each kind of work after another, and removes the tables again.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::Ordering;

use laravel::http::{Request, Response};
use laravel::task;
use serde_json::{Value, json};

use super::client::Target;
use super::jobs::{self, Handle, failed};
use super::{ops, tenants};
use crate::central_console::directory::ConsoleEngine;
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::probes::rows::{MAX_ROWS, MAX_SECONDS, Work};
use crate::central_console::state::{ConsoleState, query, state};
use crate::central_console::stats::{self, MAX_C, bounded};
use crate::config::TenancyConfig;

struct Params {
    tenant: String,
    rows: usize,
    c: usize,
    seconds: usize,
    works: Vec<Work>,
    keep: bool,
    target: Target,
}

/// The kinds of work named in `?ops=`, in the order they must run.
fn chosen(names: &str) -> Vec<Work> {
    let names: Vec<&str> = names.split(',').collect();
    Work::ALL
        .into_iter()
        .filter(|work| names.contains(&work.name()))
        .collect()
}

/// `POST /tests/api/rows?tenant=all|<id>&rows=&c=&seconds=&ops=read,list,...&keep=0|1`. Without `ops` it
/// only removes the tables.
pub(crate) async fn start(request: &Request, owner: &str) -> laravel::Result<Response> {
    let params = Params {
        tenant: query(request, "tenant").unwrap_or("all").to_owned(),
        rows: bounded(query(request, "rows"), 1000, MAX_ROWS),
        c: bounded(query(request, "c"), 16, MAX_C),
        seconds: bounded(query(request, "seconds"), 3, MAX_SECONDS),
        works: chosen(query(request, "ops").unwrap_or_default()),
        keep: query(request, "keep") == Some("1"),
        target: Target::of(request),
    };
    let state = state().await?;
    Ok(jobs::spawn(state, owner, |state, handle| async move {
        // The count at the end is right only when nobody else changes the table.
        let one = state.tenant_lock("row work");
        let Ok(_only) = one.try_lock() else {
            return failed("this test is still running");
        };
        let Ok(everyone) = tenants::all(&state).await else {
            return failed("the tenants could not be read");
        };
        let wanted = |t: &ConsoleTenant| params.tenant == "all" || t.id == params.tenant;
        let these: Vec<_> = everyone
            .into_iter()
            .filter(|t| wanted(t) && tenants::servable(t))
            .collect();
        if these.is_empty() {
            return json!({ "status": "not_tested", "reason": "there is no active tenant to work on" });
        }
        let row = run(&state, &handle, &these, &params).await;
        if params.keep && !params.works.is_empty() {
            return row;
        }
        with_dropped(row, &remove(&state, &these, params.target).await)
    }))
}

/// One request to every tenant at the same time; the answers in the same order.
async fn ask(
    state: &ConsoleState,
    these: &[ConsoleTenant],
    target: Target,
    rest: &str,
) -> Vec<Result<Value, String>> {
    let path = format!("{}/{rest}", state.probes.api);
    let path = path.as_str();
    task::map(these, these.len(), move |tenant| async move {
        let reply = target.post(&tenant.host, path, &[]).await;
        Ok::<_, Infallible>(match (ops::skipped(&reply), reply.status, &reply.json) {
            (Some(reason), ..) => Err(reason),
            (None, 200, Some(body)) if body["tenant"] == json!(tenant.id) => Ok(body.clone()),
            _ => Err(format!(
                "{}: HTTP {} {}",
                tenant.id,
                reply.status,
                reply.snippet()
            )),
        })
    })
    .await
    .unwrap_or_else(|never| match never {})
}

async fn remove(state: &ConsoleState, these: &[ConsoleTenant], target: Target) -> Vec<String> {
    let replies = ask(state, these, target, "rows-drop").await;
    replies
        .into_iter()
        .filter_map(|reply| match reply {
            Ok(body) => body["problem"].as_str().map(str::to_owned),
            Err(problem) => Some(problem),
        })
        .collect()
}

/// A table that stayed behind is a failure: the page promises to remove it.
fn with_dropped(mut row: Value, problems: &[String]) -> Value {
    if let Some(first) = problems.first() {
        row["status"] = json!("fail");
        let mut failures = row["failures"].as_array().cloned().unwrap_or_default();
        failures.push(json!(format!("a test table could not be removed: {first}")));
        row["failures"] = json!(failures);
    } else {
        row["dropped"] = json!(true);
    }
    row
}

/// Fills every table to the wanted number of rows, over as many requests as it takes.
async fn fill(
    state: &ConsoleState,
    handle: &Handle,
    these: &[ConsoleTenant],
    params: &Params,
) -> Result<(), String> {
    let mut last = 0;
    loop {
        let rest = format!("rows-fill?rows={}", params.rows);
        let replies = ask(state, these, params.target, &rest).await;
        let mut missing = false;
        let mut total = 0;
        for reply in replies {
            let body = reply?;
            let (rows, wanted) = (
                body["rows"].as_u64().unwrap_or(0),
                body["wanted"].as_u64().unwrap_or(0),
            );
            missing |= rows < wanted;
            total += rows;
        }
        if !missing || handle.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        if total <= last {
            return Err("the tables did not get more rows".to_owned());
        }
        last = total;
        handle
            .progress(json!({ "now": "fill", "rows": total, "wanted": params.rows * these.len() }));
    }
}

async fn run(
    state: &ConsoleState,
    handle: &Handle,
    these: &[ConsoleTenant],
    params: &Params,
) -> Value {
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    for (at, work) in params.works.iter().enumerate() {
        if handle.cancel.load(Ordering::Relaxed) {
            break;
        }
        handle.progress(json!({ "now": "fill", "rows": 0, "wanted": 0 }));
        // Before each kind of work: the one before it may have deleted rows.
        if let Err(problem) = fill(state, handle, these, params).await {
            if rows.is_empty() {
                return json!({ "status": "fail", "failures": [problem] });
            }
            failures.push(problem);
            break;
        }
        handle.progress(json!({ "now": work.name(), "step": at + 1, "steps": params.works.len() }));
        let rest = format!(
            "rows-work?op={}&c={}&seconds={}",
            work.name(),
            params.c,
            params.seconds
        );
        let replies = ask(state, these, params.target, &rest).await;
        let mut engines: BTreeMap<ConsoleEngine, Vec<Value>> = BTreeMap::new();
        for (tenant, reply) in these.iter().zip(replies) {
            match reply {
                Ok(body) => engines.entry(tenant.engine).or_default().push(body),
                Err(problem) => failures.push(problem),
            }
        }
        for (engine, bodies) in engines {
            let row = together(engine, *work, &bodies);
            failures.extend(problems(&row));
            rows.push(row);
        }
    }
    let connections = laravel::config()
        .get::<TenancyConfig>()
        .map(|c| c.pool_max_connections);
    json!({
        "status": if failures.is_empty() { "pass" } else { "fail" },
        "rows": rows, "failures": failures, "tenants": these.len(), "c": params.c,
        "start_rows": params.rows, "seconds": params.seconds, "connections": connections,
    })
}

/// One kind of work on every tenant of one engine, as one row.
fn together(engine: ConsoleEngine, work: Work, bodies: &[Value]) -> Value {
    let sum = |key: &str| {
        bodies
            .iter()
            .map(|b| b[key].as_u64().unwrap_or(0))
            .sum::<u64>()
    };
    let any = |key: &str| bodies.iter().any(|b| b[key] == true);
    let samples: Vec<f64> = bodies
        .iter()
        .flat_map(|b| b["samples_ms"].as_array().into_iter().flatten())
        .filter_map(Value::as_f64)
        .collect();
    // They ran at the same time, so their speeds add up.
    let speed: f64 = bodies
        .iter()
        .filter_map(|b| b["ops_per_sec"].as_f64())
        .sum();
    let wrong = |key: &str| -> Vec<&Value> {
        bodies
            .iter()
            .filter(|b| b[key]["right"] != true)
            .map(|b| &b["tenant"])
            .collect()
    };
    json!({
        "engine": engine, "op": work.name(), "tenants": bodies.len(),
        "count": samples.len(), "ops_per_sec": stats::round(speed), "latency_ms": stats::latency(&samples),
        "gave_up": sum("gave_up"), "errors": sum("errors"), "wrong_tenant": sum("wrong_tenant"),
        "first_error": bodies.iter().find_map(|b| b["first_error"].as_str()),
        "none_left": any("none_left"), "capped": any("capped"),
        "rows_wrong": wrong("rows"), "counter_wrong": wrong("counter"),
    })
}

/// What makes a row a failure. Giving up is not one: the database said so and changed nothing.
fn problems(row: &Value) -> Vec<String> {
    let what = format!(
        "{} on {}",
        row["op"].as_str().unwrap_or("?"),
        row["engine"].as_str().unwrap_or("?")
    );
    let count = |key: &str| row[key].as_u64().unwrap_or(0);
    let mut out = Vec::new();
    if count("wrong_tenant") > 0 {
        out.push(format!(
            "{what}: {} rows of another tenant were read",
            count("wrong_tenant")
        ));
    }
    if count("errors") > 0 {
        let first = row["first_error"].as_str().unwrap_or("");
        out.push(format!(
            "{what}: {} errors, first: {first}",
            count("errors")
        ));
    }
    if row["rows_wrong"] != json!([]) {
        out.push(format!(
            "{what}: the number of rows is wrong for {}",
            row["rows_wrong"]
        ));
    }
    if row["counter_wrong"] != json!([]) {
        out.push(format!(
            "{what}: a change of the one row was lost for {}",
            row["counter_wrong"]
        ));
    }
    if count("count") == 0 {
        out.push(format!("{what}: no operation finished"));
    }
    out
}

#[cfg(test)]
mod tests;
