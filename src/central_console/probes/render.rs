//! The same rows of the tenant as an HTML page from the server or as JSON for the browser. Every
//! row names its tenant, so the console can check that an answer carries only its own.

use std::fmt::Write as _;
use std::time::Instant;

use laravel::db;
use laravel::http::{IntoResponse, Json, Request, Response};
use serde_json::{Value, json};

use super::Probe;
use crate::central_console::state::query;
use crate::central_console::stats::bounded;

const MAX_ROWS: usize = 500;

async fn rows(request: &Request) -> laravel::Result<Vec<(i64, String, String)>> {
    let limit = i64::try_from(bounded(query(request, "rows"), 50, MAX_ROWS)).unwrap_or(50);
    db::query!(
        "SELECT id, tenant_id, payload FROM tenancy_pro_console_load ORDER BY id DESC LIMIT {limit}"
    )
    .select()
    .await?
    .iter()
    .map(|r| {
        Ok((
            r.try_get("id")?,
            r.try_get("tenant_id")?,
            r.try_get("payload")?,
        ))
    })
    .collect()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `GET /probe/ssr?rows=`.
pub(super) async fn ssr(request: Request) -> laravel::Result<Response> {
    let started = Instant::now();
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped.into_response()),
    };
    let data = rows(&request).await?;
    let id = escape(&probe.id);
    let mut html = format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8><title>{id} report</title></head><body><h1 data-tenant=\"{id}\">{id} report</h1><table><thead><tr><th>id</th><th>tenant</th><th>payload</th></tr></thead><tbody>"
    );
    for (row, tenant, payload) in &data {
        let (tenant, payload) = (escape(tenant), escape(payload));
        let _ = write!(
            html,
            "<tr><td>{row}</td><td class=t>{tenant}</td><td>{payload}</td></tr>"
        );
    }
    let _ = write!(
        html,
        "</tbody></table><p id=meta data-rows=\"{}\" data-server-ms=\"{:.3}\"></p></body></html>",
        data.len(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    Ok(Response::new(html).with_header("content-type", "text/html; charset=utf-8"))
}

/// `GET /probe/csr?rows=`.
pub(super) async fn csr(request: Request) -> laravel::Result<Json<Value>> {
    let started = Instant::now();
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let list: Vec<Value> = rows(&request)
        .await?
        .iter()
        .map(|(row, tenant, payload)| json!({ "id": row, "tenant": tenant, "payload": payload }))
        .collect();
    Ok(Json(json!({
        "tenant": probe.id,
        "rows": list,
        "server_ms": started.elapsed().as_secs_f64() * 1000.0,
    })))
}
