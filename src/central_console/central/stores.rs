//! Redis against no Redis: the same cache writes and reads of a tenant through each kind of store
//! the application has. A store that cannot be tested has a reason instead of numbers.

use std::sync::Arc;

use laravel::http::{Request, Response};
use serde_json::{Value, json};

use super::client::Target;
use super::jobs::{self, Handle, failed};
use super::ops;
use super::tenants;
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::state::{ConsoleState, query, state};
use crate::central_console::stats::{MAX_C, bounded};

/// The stores to compare: the first the application has of each kind, preferring the usual names.
fn candidates() -> [(&'static str, Option<String>); 3] {
    let stores = &laravel::config().cache.stores;
    let of = |driver: &str| {
        let usual = stores.get(driver).filter(|s| s.driver() == driver);
        usual.map(|_| driver.to_owned()).or_else(|| {
            let found = stores.iter().find(|(_, store)| store.driver() == driver);
            found.map(|(name, _)| name.clone())
        })
    };
    [
        ("memory", of("memory")),
        (
            "database",
            super::super::demo::cache_store().or_else(|| of("database")),
        ),
        ("redis", of("redis")),
    ]
}

/// `POST /tests/api/stores?tenant=&n=&c=`.
pub(crate) async fn start(request: &Request, owner: &str) -> laravel::Result<Response> {
    let n = bounded(query(request, "n"), 500, 1000);
    let c = bounded(query(request, "c"), 8, MAX_C);
    let tenant = query(request, "tenant").unwrap_or_default().to_owned();
    let target = Target::of(request);
    Ok(jobs::spawn(state().await?, owner, move |state, handle| {
        compare(state, handle, target, tenant, n, c)
    }))
}

async fn compare(
    state: Arc<ConsoleState>,
    handle: Arc<Handle>,
    target: Target,
    tenant: String,
    n: usize,
    c: usize,
) -> Value {
    let all = tenants::all(&state).await.unwrap_or_default();
    let mut active = all.iter().filter(|t| tenants::servable(t));
    let Some(own) = active
        .clone()
        .find(|t| t.id == tenant)
        .or_else(|| active.next())
    else {
        return failed("there is no active tenant");
    };
    let peer = super::run::peer_of(own, &all);
    let mut rows = Vec::new();
    for (kind, store) in candidates() {
        handle.progress(json!({ "now": kind }));
        let row = match store {
            None => json!({ "skipped": format!("the application has no {kind} cache store") }),
            Some(store) => measure(&state, target, own, peer, &store, n, c).await,
        };
        let mut row = row;
        row["kind"] = json!(kind);
        rows.push(row);
    }
    let bad = rows.iter().filter(|r| r["passed"] == false).count();
    json!({
        "status": if bad == 0 { "pass" } else { "fail" },
        "tenant": own.id, "n": n, "c": c, "stores": rows, "verdict": verdict(&rows), "failures": [],
    })
}

async fn measure(
    state: &ConsoleState,
    target: Target,
    own: &ConsoleTenant,
    peer: &ConsoleTenant,
    store: &str,
    n: usize,
    c: usize,
) -> Value {
    let prefix = &state.probes.api;
    // The neighbour writes under the same name first, so isolation has something to go wrong with.
    let theirs = format!("{prefix}/cache?store={store}&peer={}", own.id);
    let other = target.post(&peer.host, &theirs, &[]).await;
    if let Some(reason) = ops::skipped(&other) {
        return json!({ "store": store, "skipped": reason });
    }
    let path = format!("{prefix}/cache?store={store}&peer={}", peer.id);
    let checked = target.post(&own.host, &path, &[]).await;
    let isolated = checked.field("pass") == Some(&json!(true));
    let path = format!("{prefix}/cache-load?store={store}&n={n}&c={c}");
    let reply = target.post(&own.host, &path, &[]).await;
    let found = reply.json.clone();
    let Some(mut row) = found.filter(|row| row["done"].is_u64()) else {
        return json!({
            "store": store, "passed": false, "isolated": isolated,
            "first_error": format!("HTTP {}: {}", reply.status, reply.snippet()),
        });
    };
    row["isolated"] = json!(isolated && row["wrong_tenant"] == 0);
    if row["isolated"] == false {
        row["passed"] = json!(false);
    }
    row
}

/// One sentence from the measured rows only.
fn verdict(rows: &[Value]) -> String {
    let speed = |r: &Value| r["ops_per_sec"].as_f64().unwrap_or(0.0);
    let kind = |r: &Value| r["kind"].as_str().unwrap_or("?").to_owned();
    let mut measured: Vec<&Value> = rows.iter().filter(|r| r["passed"] == true).collect();
    measured.sort_by(|a, b| speed(b).total_cmp(&speed(a)));
    let Some(first) = measured.first() else {
        return "No store could be measured.".to_owned();
    };
    let mut text = format!(
        "{} did the most here: {:.0} operations per second",
        capital(&kind(first)),
        speed(first)
    );
    for other in &measured[1..] {
        text.push_str(&format!(", {} {:.0}", kind(other), speed(other)));
    }
    text.push('.');
    for row in rows.iter().filter(|r| r["skipped"].is_string()) {
        text.push_str(&format!(" {} was not measured.", capital(&kind(row))));
    }
    if measured.len() < rows.iter().filter(|r| !r["skipped"].is_string()).count() {
        text.push_str(" At least one store failed.");
    }
    text
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or(String::new(), |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_names_only_what_was_measured() {
        let rows = [
            json!({ "kind": "memory", "passed": true, "ops_per_sec": 9000.0 }),
            json!({ "kind": "database", "passed": true, "ops_per_sec": 40.0 }),
            json!({ "kind": "redis", "skipped": "REDIS_URL is not set" }),
        ];
        assert_eq!(
            verdict(&rows),
            "Memory did the most here: 9000 operations per second, database 40. Redis was not measured."
        );
        assert_eq!(verdict(&rows[2..]), "No store could be measured. ".trim());
        let failed = [json!({ "kind": "redis", "passed": false })];
        assert_eq!(verdict(&failed), "No store could be measured.");
    }
}
