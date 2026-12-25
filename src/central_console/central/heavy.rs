//! The heavy load: many requests at once, spread over every active tenant, through the server's
//! whole stack. It counts what it is for: answers of another tenant (which must be 0), requests
//! the connection limits turned away, and errors, with speed and latency.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use laravel::http::{Request, Response};
use serde_json::{Value, json};

use super::client::{Reply, Target};
use super::jobs::{self, Handle, failed};
use super::tenants;
use crate::central_console::budget::{self, Batch};
use crate::central_console::directory::ConsoleTenant;
use crate::central_console::state::{ConsoleState, query, state};
use crate::central_console::stats::{self, bounded, round};

/// Most requests of one load, and most at once. The page's own limits; the server clamps to them.
pub(crate) const MAX_REQUESTS: usize = 50_000;
pub(crate) const MAX_AT_ONCE: usize = 256;
/// The time budget the page may choose from, in seconds.
const SECONDS: (usize, usize) = (20, 120);

/// How one request ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum End {
    Right,
    /// The answer named another tenant.
    Leak,
    /// 503: the connection limits had no room.
    Refused,
    Error,
}

struct Sent {
    end: End,
    tenant: usize,
    ms: f64,
}

/// Judges one answer for a request that went to the host of `id`.
fn judge(status: u16, tenant: &str, connection: &str, id: &str) -> End {
    match status {
        200 if tenant == id && connection == format!("tenant:{id}") => End::Right,
        200 => End::Leak,
        503 => End::Refused,
        _ => End::Error,
    }
}

fn judged(reply: &Reply, id: &str) -> End {
    judge(
        reply.status,
        reply.text_of("tenant"),
        reply.text_of("connection"),
        id,
    )
}

/// `POST /tests/api/heavy?n=&c=&seconds=`.
pub(crate) async fn start(request: &Request, owner: &str) -> laravel::Result<Response> {
    let n = bounded(query(request, "n"), 5000, MAX_REQUESTS);
    let c = bounded(query(request, "c"), 64, MAX_AT_ONCE);
    let seconds = bounded(query(request, "seconds"), SECONDS.0, SECONDS.1).max(5);
    let target = Target::of(request);
    Ok(jobs::spawn(
        state().await?,
        owner,
        move |state, handle| async move {
            // Two heavy loads at once would only measure each other.
            let one = state.tenant_lock("heavy load");
            let Ok(_only) = one.try_lock() else {
                return failed("another heavy load is still running");
            };
            run(
                &state,
                &handle,
                target,
                n,
                c,
                Duration::from_secs(seconds as u64),
            )
            .await
        },
    ))
}

async fn run(
    state: &ConsoleState,
    handle: &Handle,
    target: Target,
    n: usize,
    c: usize,
    limit: Duration,
) -> Value {
    let everyone = match tenants::all(state).await {
        Ok(all) => all,
        Err(error) => return failed(&format!("the tenants could not be read: {error}")),
    };
    let active: Vec<ConsoleTenant> = everyone.into_iter().filter(tenants::servable).collect();
    if active.is_empty() {
        return json!({ "status": "not_tested", "reason": "there is no active tenant", "failures": [] });
    }
    let path = format!("{}/identity", state.probes.api);
    let done = AtomicUsize::new(0);
    let (active, path, done) = (&active, path.as_str(), &done);
    let batch = budget::run(n, c, limit, Some(&handle.cancel), move |i| async move {
        let at = i % active.len();
        let tenant = &active[at];
        let reply = target.get(&tenant.host, path, &[]).await;
        let sent = Sent {
            end: judged(&reply, &tenant.id),
            tenant: at,
            ms: reply.ms,
        };
        let finished = done.fetch_add(1, Ordering::Relaxed) + 1;
        if finished.is_multiple_of(100) {
            handle.progress(json!({ "done": finished, "requested": n }));
        }
        sent
    })
    .await;
    row(&batch, active, c)
}

fn row(batch: &Batch<Sent>, tenants: &[ConsoleTenant], c: usize) -> Value {
    let count = |end: End| batch.results.iter().filter(|s| s.end == end).count();
    let (leaks, refused, errors) = (count(End::Leak), count(End::Refused), count(End::Error));
    let right: Vec<f64> = batch
        .results
        .iter()
        .filter(|s| s.end == End::Right)
        .map(|s| s.ms)
        .collect();
    // Being turned away by the limits is what they are for: shown, but not a failure.
    let passed = budget::passed(right.len(), errors, leaks);
    let mut failures = Vec::new();
    if leaks > 0 {
        failures.push(format!("{leaks} answers came from another tenant"));
    }
    if errors > 0 {
        failures.push(format!("{errors} requests failed"));
    }
    if right.is_empty() {
        failures.push("no request was served".to_owned());
    }
    let per_tenant: Vec<Value> = tenants
        .iter()
        .enumerate()
        .map(|(at, tenant)| {
            let own = |end: End| {
                batch
                    .results
                    .iter()
                    .filter(|s| s.tenant == at && s.end == end)
                    .count()
            };
            json!({
                "tenant": tenant.id, "engine": tenant.engine,
                "served": own(End::Right), "leaks": own(End::Leak),
                "refused": own(End::Refused), "errors": own(End::Error),
            })
        })
        .collect();
    let mut row = json!({
        "status": if passed { "pass" } else { "fail" },
        "c": c, "tenants": per_tenant,
        "served": right.len(), "leaks": leaks, "pool_refusals": refused, "errors": errors,
        "requests_per_sec": stats::ops_per_sec(batch.done(), batch.total_ms),
        "served_per_sec": stats::ops_per_sec(right.len(), batch.total_ms),
        "latency_ms": stats::latency(&right), "histogram": stats::histogram(&right),
        "seconds": round(batch.total_ms / 1000.0), "failures": failures,
    });
    batch.describe(&mut row, None);
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::central_console::directory::ConsoleEngine;

    fn load(ends: &[End]) -> Value {
        let tenant = ConsoleTenant {
            id: "a".to_owned(),
            host: "a.test".to_owned(),
            engine: ConsoleEngine::Sqlite,
            status: "active".to_owned(),
            database: "a".to_owned(),
        };
        let sent = |end: &End| Sent {
            end: *end,
            tenant: 0,
            ms: 2.0,
        };
        let batch = Batch {
            requested: 100,
            results: ends.iter().map(sent).collect(),
            total_ms: 20_000.0,
            limit: Duration::from_secs(20),
        };
        row(&batch, &[tenant], 8)
    }

    #[test]
    fn an_answer_is_judged_by_tenant_and_connection() {
        assert_eq!(judge(200, "a", "tenant:a", "a"), End::Right);
        assert_eq!(judge(200, "b", "tenant:b", "a"), End::Leak);
        assert_eq!(judge(200, "a", "tenant:b", "a"), End::Leak);
        assert_eq!(judge(503, "", "", "a"), End::Refused);
        assert_eq!(judge(0, "", "", "a"), End::Error);
    }

    #[test]
    fn a_leak_or_an_error_fails_also_when_the_load_stopped_early() {
        let good = load(&[End::Right, End::Right, End::Refused]);
        assert_eq!(
            (&good["status"], &good["pool_refusals"]),
            (&json!("pass"), &json!(1))
        );
        assert_eq!(
            (&good["done"], &good["stopped_early"]),
            (&json!(3), &json!(true))
        );
        assert_eq!(load(&[End::Right, End::Leak])["status"], "fail");
        assert_eq!(load(&[End::Right, End::Error])["status"], "fail");
        assert_eq!(
            load(&[End::Refused])["status"],
            "fail",
            "nothing was served"
        );
        assert_eq!(load(&[])["status"], "fail");
    }
}
