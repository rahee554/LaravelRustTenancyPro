//! Runs one test `n` times (at most 2000), `c` at once (at most 64), against one tenant, and
//! answers the tenant's row: status, speed, latency, errors, the first run's checks and any
//! distinct failures.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use laravel::http::{Request, Response};
use serde_json::{Value, json};

use super::client::Target;
use super::jobs::{self, Handle, failed};
use super::live::status_of;
use super::ops::{self, Ctx, FEATURES, Outcome};
use super::{registry, render, tenants};
use crate::central_console::budget;
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::operations;
use crate::central_console::state::{ConsoleState, query, state};
use crate::central_console::stats::{self, Checks, MAX_C, MAX_N, bounded};

/// The budget of a repeated test. The run is a background job, not a request, so it may take
/// longer than one; each of its operations is a request of its own.
const LIMIT: Duration = Duration::from_secs(60);
/// Distinct failures kept in a row.
const MAX_FAILURES: usize = 8;

/// One run, as the page asked for it.
struct Params {
    feature: String,
    tenant: String,
    n: usize,
    c: usize,
    store: String,
    target: Target,
}

/// `POST /tests/api/run?feature=&tenant=&n=&c=&store=`.
pub(crate) async fn start(request: &Request, owner: &str) -> laravel::Result<Response> {
    let text = |name: &str, default: &str| query(request, name).unwrap_or(default).to_owned();
    let params = Params {
        feature: text("feature", ""),
        tenant: text("tenant", ""),
        n: bounded(query(request, "n"), 1, MAX_N),
        c: bounded(query(request, "c"), 1, MAX_C),
        store: text("store", "memory"),
        target: Target::of(request),
    };
    let state = state().await?;
    Ok(jobs::spawn(state, owner, |state, handle| async move {
        execute(state, handle, params)
            .await
            .unwrap_or_else(|error| failed(&format!("the run failed: {error}")))
    }))
}

/// Another tenant for the checks that need one: active, and on the same engine when possible.
pub(crate) fn peer_of<'a>(
    tenant: &'a ConsoleTenant,
    all: &'a [ConsoleTenant],
) -> &'a ConsoleTenant {
    let at = all.iter().position(|t| t.id == tenant.id).unwrap_or(0);
    let after = all[at..].iter().chain(&all[..at]).skip(1);
    let others: Vec<&ConsoleTenant> = after.filter(|t| tenants::servable(t)).collect();
    let same = others.iter().find(|t| t.engine == tenant.engine);
    same.or(others.first()).copied().unwrap_or(tenant)
}

async fn execute(
    state: Arc<ConsoleState>,
    handle: Arc<Handle>,
    params: Params,
) -> laravel::Result<Value> {
    let Params {
        feature,
        tenant,
        n,
        c,
        store,
        target,
    } = params;
    let everyone = tenants::all(&state).await?;
    let Some(row) = everyone.iter().find(|t| t.id == tenant).cloned() else {
        return Ok(failed("this tenant is not in the console's list"));
    };
    let known = FEATURES.contains(&feature.as_str()) || operations::is_square(&feature);
    if !known {
        return Ok(failed("there is no such test"));
    }
    let ctx = Ctx {
        peer: peer_of(&row, &everyone).clone(),
        tenant: row,
        everyone,
        store: store.clone(),
        target,
        state: state.clone(),
    };
    let id = ctx.tenant.id.as_str();
    state.live.begin(id, &feature);
    let mut row = if !tenants::servable(&ctx.tenant) {
        not_tested(&format!(
            "the tenant is {}, so it answers no requests",
            ctx.tenant.status
        ))
    } else if feature != "maintenance" && operations::in_maintenance(id).await {
        not_tested("the tenant is in maintenance; end it in Operations first")
    } else {
        match feature.as_str() {
            "registry" => registry::run(&ctx, n, c).await,
            "stress" => stress(&ctx, n, c).await,
            square if operations::is_square(square) => {
                let outcome = operations::square(square, &ctx).await;
                one(&ctx, square, outcome)
            }
            _ => repeated(&feature, &ctx, &handle, n, c).await,
        }
    };
    let status = match row["status"].as_str() {
        Some("pass") => "pass",
        Some("not_tested") => "not_tested",
        _ => "fail",
    };
    for (key, value) in [
        ("tenant", json!(id)),
        ("host", json!(ctx.tenant.host)),
        ("engine", json!(ctx.tenant.engine)),
        ("feature", json!(feature)),
        ("store", json!(store)),
        ("n", json!(n)),
        ("c", json!(c)),
    ] {
        row[key] = value;
    }
    let square = if feature == "cache" {
        format!("cache:{store}")
    } else {
        feature.clone()
    };
    let failures = row["failures"].as_array().cloned().unwrap_or_default();
    let summary = json!({
        "status": status, "ops_per_sec": row["ops_per_sec"], "p95": row["latency_ms"]["p95"],
        "n": n, "c": c, "done": row["done"], "failed_ops": row["failed_ops"],
        "failures": failures.iter().take(3).collect::<Vec<_>>(),
        "reason": row["reason"], "note": row["note"],
    });
    state.live.finish(id, &square, status, summary);
    let pass = match status {
        "pass" => json!(true),
        "fail" => json!(false),
        _ => Value::Null,
    };
    let note = row["note"]
        .as_str()
        .or(row["reason"].as_str())
        .unwrap_or("");
    let ms = row["total_ms"].as_f64().unwrap_or(0.0);
    state
        .live
        .event(id, &format!("{feature} finished"), pass, ms, note);
    Ok(row)
}

fn not_tested(reason: &str) -> Value {
    json!({ "status": "not_tested", "reason": reason, "total_ms": 0, "failures": [] })
}

/// The row of a test that runs once however large `n` is.
fn one(ctx: &Ctx, feature: &str, outcome: Outcome) -> Value {
    if let Some(reason) = outcome.skipped {
        return not_tested(&reason);
    }
    let id = &ctx.tenant.id;
    let passed = outcome.checks.all_pass();
    ctx.state.live.op_started(id);
    ctx.state.live.op_finished(id, outcome.ms, passed);
    ctx.state
        .live
        .checks(id, feature, &outcome.checks, outcome.ms);
    json!({
        "status": status_of(&outcome.checks),
        "requested": 1, "done": 1, "passed_ops": usize::from(passed), "failed_ops": usize::from(!passed),
        "total_ms": stats::round(outcome.ms), "latency_ms": stats::latency(&[outcome.ms]),
        "failures": outcome.checks.failed(), "checks": outcome.checks.0,
    })
}

async fn repeated(feature: &str, ctx: &Ctx, handle: &Handle, n: usize, c: usize) -> Value {
    let (id, live) = (ctx.tenant.id.as_str(), &ctx.state.live);
    if feature == "ssr" || feature == "csr" {
        render::prepare(ctx).await;
    }
    let batch = budget::run(n, c, LIMIT, Some(&handle.cancel), move |_| async move {
        live.op_started(id);
        let outcome = ops::op(feature, ctx).await;
        live.op_finished(id, outcome.ms, outcome.pass() || outcome.skipped.is_some());
        outcome
    })
    .await;
    let Some(first) = batch.results.first() else {
        return failed("no operation finished");
    };
    if let Some(reason) = &first.skipped {
        live.event(id, feature, Value::Null, 0.0, reason);
        return not_tested(reason);
    }
    live.checks(id, feature, &first.checks, first.ms);
    let mut failures: BTreeSet<String> = first.checks.failed().into_iter().collect();
    for outcome in batch.results.iter().skip(1).filter(|o| !o.pass()) {
        for text in outcome
            .checks
            .failed()
            .into_iter()
            .chain(outcome.skipped.clone())
        {
            if failures.len() < MAX_FAILURES && failures.insert(text.clone()) {
                live.event(id, feature, json!(false), outcome.ms, &text);
            }
        }
    }
    let latencies: Vec<f64> = batch.results.iter().map(|o| o.ms).collect();
    // An operation whose checks were all skipped is not counted as failed.
    let fails = |o: &&Outcome| !o.checks.failed().is_empty() || o.skipped.is_some();
    let failed_ops = batch.results.iter().filter(fails).count();
    let status = match status_of(&first.checks) {
        _ if failed_ops > 0 => "fail",
        "not_tested" => "not_tested",
        _ => "pass",
    };
    let mut row = json!({
        "status": status,
        "passed_ops": batch.done() - failed_ops, "failed_ops": failed_ops,
        "ops_per_sec": stats::ops_per_sec(batch.done(), batch.total_ms),
        "latency_ms": stats::latency(&latencies),
        "histogram": stats::histogram(&latencies),
        "checks": first.checks.0,
        "failures": failures,
    });
    batch.describe(&mut row, None);
    if feature == "ssr" || feature == "csr" {
        row["render"] = render::summary(&batch.results);
    }
    row
}

/// Database load inside the tenant's scope: one request that runs `n` operations.
async fn stress(ctx: &Ctx, n: usize, c: usize) -> Value {
    let (id, live) = (ctx.tenant.id.as_str(), &ctx.state.live);
    live.op_started(id);
    let path = ctx.probe(&format!("stress?n={n}&c={c}"));
    let reply = ctx.target.post(&ctx.tenant.host, &path, &[]).await;
    if let Some(reason) = ops::skipped(&reply) {
        live.op_finished(id, reply.ms, true);
        return not_tested(&reason);
    }
    let body = reply.json.clone().unwrap_or(Value::Null);
    let mut checks = Checks::default();
    let row = stress_row(id, reply.status, &body, &reply.snippet(), &mut checks);
    live.op_finished(id, reply.ms, checks.all_pass());
    live.checks(id, "stress", &checks, reply.ms);
    row
}

/// The row of a load answer. Pass or fail comes from errors and wrong-tenant reads only; a load
/// that stopped early keeps its note, and one without a readable answer has no finished operation.
fn stress_row(id: &str, http: u16, body: &Value, said: &str, checks: &mut Checks) -> Value {
    let number = |key: &str| body[key].as_u64();
    let (Some(errors), Some(wrong), Some(done)) =
        (number("errors"), number("mismatches"), number("done"))
    else {
        checks.add(
            "load_finished",
            false,
            format!("HTTP {http} without a result: {said}"),
        );
        return json!({
            "status": "fail", "done": 0, "passed_ops": 0, "failed_ops": 0,
            "checks": checks.0, "failures": checks.failed(),
        });
    };
    checks.add("load_finished", done > 0, format!("{done} operations ran"));
    let first = body["first_error"].as_str().unwrap_or("");
    checks.add("no_errors", errors == 0, format!("{errors} errors {first}"));
    checks.add(
        "every_read_from_own_tenant",
        wrong == 0 && http == 200 && body["tenant"] == json!(id),
        format!("{wrong} answers of another tenant"),
    );
    let mut row = body.clone();
    row["status"] = json!(status_of(checks));
    row["passed_ops"] = body["ok"].clone();
    row["failed_ops"] = json!(errors + wrong);
    row["failures"] = json!(checks.failed());
    row["checks"] = json!(checks.0);
    row
}

#[cfg(test)]
mod tests;
