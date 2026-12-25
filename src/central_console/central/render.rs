//! A page built by the server against the same rows built by the browser. The runner measures full
//! answers; [`proxy`] hands one answer to the page, which draws it and measures the time until it
//! is usable.

use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::client::Target;
use super::ops::{Ctx, Outcome, skipped};
use super::tenants;
use crate::central_console::state::{query, state};
use crate::central_console::stats::{self, Checks, bounded};

/// Rows per page in the test, and the most a page may ask for.
const ROWS: usize = 100;
const MAX_ROWS: usize = 500;

/// Whether `body` holds a row of another tenant.
fn foreign(body: &str, mode: &str, own: &str, ctx: &Ctx) -> Vec<String> {
    let others = ctx.everyone.iter().map(|t| &t.id).filter(|id| *id != own);
    let holds = |id: &&String| {
        if mode == "ssr" {
            body.contains(&format!("<td class=t>{id}</td>"))
                || body.contains(&format!("data-tenant=\"{id}\""))
        } else {
            body.contains(&format!("\"tenant\":\"{id}\""))
        }
    };
    others.filter(holds).cloned().collect()
}

/// Makes sure the tenant has rows to draw.
pub(super) async fn prepare(ctx: &Ctx) {
    let rows = ctx.probe(&format!("stress?n={}&c=4", ROWS * 2 + 20));
    let _ = ctx.target.post(&ctx.tenant.host, &rows, &[]).await;
}

pub(super) async fn op(ctx: &Ctx, mode: &str) -> Outcome {
    let path = ctx.probe(&format!("{mode}?rows={ROWS}"));
    let reply = ctx.target.get(&ctx.tenant.host, &path, &[]).await;
    if let Some(reason) = skipped(&reply) {
        return Outcome::skipped(reason);
    }
    let mut checks = Checks::default();
    checks.add(
        "answered",
        reply.status == 200,
        format!("HTTP {}", reply.status),
    );
    let id = &ctx.tenant.id;
    let (own, rows, server_ms) = if mode == "ssr" {
        let after = reply.text.split("data-server-ms=\"").nth(1);
        let server = after.and_then(|s| s.split('"').next()?.parse::<f64>().ok());
        (
            reply.text.contains(&format!("data-tenant=\"{id}\"")),
            reply.text.matches("<td class=t>").count(),
            server,
        )
    } else {
        let rows = reply
            .field("rows")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let server = reply.field("server_ms").and_then(Value::as_f64);
        (reply.text_of("tenant") == id, rows, server)
    };
    checks.0.push(json!({
        "name": "names_own_tenant", "pass": own && rows > 0,
        "detail": format!("{rows} rows, {} bytes", reply.text.len()),
        "bytes": reply.text.len(), "rows": rows, "server_ms": server_ms,
    }));
    let others = foreign(&reply.text, mode, id, ctx);
    checks.add(
        "no_rows_of_other_tenants",
        others.is_empty(),
        if others.is_empty() {
            "only own rows".to_owned()
        } else {
            others.join(", ")
        },
    );
    Outcome::of(reply.ms, checks)
}

/// Bytes, rows and time in the handler over every run.
pub(super) fn summary(outcomes: &[Outcome]) -> Value {
    let found: Vec<&Value> = outcomes
        .iter()
        .filter_map(|o| o.checks.0.iter().find(|c| c["name"] == "names_own_tenant"))
        .collect();
    let values = |key: &str| -> Vec<f64> { found.iter().filter_map(|c| c[key].as_f64()).collect() };
    let mean = |key: &str| {
        let list = values(key);
        (!list.is_empty()).then(|| stats::round(list.iter().sum::<f64>() / list.len() as f64))
    };
    json!({
        "bytes_avg": mean("bytes"),
        "rows_avg": mean("rows"),
        "server_ms": stats::latency(&values("server_ms")),
    })
}

/// `POST /tests/api/render?mode=ssr|csr&tenant=&rows=`: one answer of the tenant for the browser.
pub(crate) async fn proxy(request: &Request) -> laravel::Result<Json<Value>> {
    let state = state().await?;
    let mode = if query(request, "mode") == Some("csr") {
        "csr"
    } else {
        "ssr"
    };
    let rows = bounded(query(request, "rows"), ROWS, MAX_ROWS);
    let Some(tenant) = tenants::named(&state, request).await? else {
        return Ok(Json(json!({ "status": 404, "error": "unknown tenant" })));
    };
    let path = format!("{}/{mode}?rows={rows}", state.probes.api);
    let reply = Target::of(request).get(&tenant.host, &path, &[]).await;
    Ok(Json(json!({
        "tenant": tenant.id, "mode": mode, "status": reply.status, "loopback_ms": reply.ms,
        "bytes": reply.text.len(), "skipped": skipped(&reply), "body": state.probes.masked(&reply.text),
    })))
}
