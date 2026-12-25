//! The live request feed: a ring of the last tenant requests, whoever sent them, each with its
//! tenant, host, path, status and stage times. The page asks for the records after the last one it
//! saw and draws exactly the traffic that happened.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

use laravel::http::{Json, Request};
use serde::Serialize;
use serde_json::{Value, json};

use crate::central_console::state::{lock, query, state};

const CAPACITY: usize = 8192;
const MAX_REPLY: usize = 3000;
/// Hosts counted at most. A tenant host comes from the registry, but a refused request can name
/// any host, so the maps stop growing here.
const MAX_HOSTS: usize = 2000;
/// Server time above which a successful request counts as slow.
const SLOW_MS: f64 = 250.0;

/// One finished request.
#[derive(Clone, Serialize)]
pub(crate) struct Record {
    pub seq: u64,
    /// Milliseconds since the server started, when the request finished.
    pub at_ms: f64,
    /// The resolved tenant; empty when the request was refused before one was found.
    pub tenant: String,
    pub host: String,
    pub path: String,
    pub status: u16,
    pub ms: f64,
    /// Resolve, connect, handler, response. `None` for a stage the request never reached.
    pub stages: [Option<f64>; 4],
    /// `ok`, `slow`, `error` or `refused`.
    pub outcome: &'static str,
    /// The stage that ended the request early, if one did.
    pub stopped_at: Option<&'static str>,
}

/// Exact totals of one tenant: the ring keeps only the newest records, these count every request.
#[derive(Clone, Default, Serialize)]
struct Totals {
    total: u64,
    ok: u64,
    slow: u64,
    error: u64,
    refused: u64,
}

struct Ring {
    started: Instant,
    next: u64,
    records: VecDeque<Record>,
    totals: HashMap<String, Totals>,
    in_flight: HashMap<String, u64>,
}

/// The request feed.
pub(crate) struct Flow(Mutex<Ring>);

impl Default for Flow {
    fn default() -> Self {
        Self(Mutex::new(Ring {
            started: Instant::now(),
            next: 1,
            records: VecDeque::new(),
            totals: HashMap::new(),
            in_flight: HashMap::new(),
        }))
    }
}

/// How a request ended, for its colour on the page.
pub(crate) fn outcome(status: u16, ms: f64, tenant_found: bool) -> &'static str {
    match status {
        _ if !tenant_found => "refused",
        503 | 400..=499 => "refused",
        500..=599 => "error",
        _ if ms > SLOW_MS => "slow",
        _ => "ok",
    }
}

impl Flow {
    /// A request entered the tenant stack.
    pub(crate) fn begin(&self, host: &str) {
        let mut ring = lock(&self.0);
        if ring.in_flight.len() < MAX_HOSTS || ring.in_flight.contains_key(host) {
            *ring.in_flight.entry(host.to_owned()).or_default() += 1;
        }
    }

    /// It left the tenant stack, finished or not.
    pub(crate) fn end(&self, host: &str) {
        let mut ring = lock(&self.0);
        if let Some(n) = ring.in_flight.get_mut(host) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                ring.in_flight.remove(host);
            }
        }
    }

    /// Adds one finished request; `seq` and `at_ms` are filled in here.
    pub(crate) fn push(&self, mut record: Record) {
        let mut ring = lock(&self.0);
        let key = if record.tenant.is_empty() {
            "(no tenant)"
        } else {
            &record.tenant
        };
        let totals = ring.totals.entry(key.to_owned()).or_default();
        totals.total += 1;
        match record.outcome {
            "ok" => totals.ok += 1,
            "slow" => totals.slow += 1,
            "error" => totals.error += 1,
            _ => totals.refused += 1,
        }
        record.path.truncate(record.path.floor_char_boundary(200));
        record.host.truncate(record.host.floor_char_boundary(255));
        record.seq = ring.next;
        record.at_ms = ring.started.elapsed().as_secs_f64() * 1000.0;
        ring.next += 1;
        if ring.records.len() == CAPACITY {
            ring.records.pop_front();
        }
        ring.records.push_back(record);
    }

    fn since(&self, since: u64) -> Value {
        let ring = lock(&self.0);
        let fresh: Vec<&Record> = ring.records.iter().filter(|r| r.seq > since).collect();
        let dropped = fresh.len().saturating_sub(MAX_REPLY);
        json!({
            "now_ms": ring.started.elapsed().as_secs_f64() * 1000.0,
            "last_seq": ring.next - 1,
            "dropped": dropped,
            "slow_ms": SLOW_MS,
            "totals": ring.totals,
            "in_flight": ring.in_flight,
            "records": &fresh[dropped..],
        })
    }
}

/// `GET /tests/api/flow?since=<seq>`: the records after `seq`, the newest 3000 at most.
pub(crate) async fn show(request: &Request) -> laravel::Result<Json<Value>> {
    let since = query(request, "since")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    Ok(Json(state().await?.flow.since(since)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(tenant: &str) -> Record {
        Record {
            seq: 0,
            at_ms: 0.0,
            tenant: tenant.to_owned(),
            host: "a.test".to_owned(),
            path: "/".repeat(500),
            status: 200,
            ms: 1.0,
            stages: [None; 4],
            outcome: "ok",
            stopped_at: None,
        }
    }

    #[test]
    fn the_ring_and_a_reply_are_bounded_and_totals_stay_exact() {
        let flow = Flow::default();
        for _ in 0..CAPACITY + 500 {
            flow.push(record("a"));
        }
        assert_eq!(lock(&flow.0).records.len(), CAPACITY);
        let reply = flow.since(0);
        assert_eq!(reply["records"].as_array().map(Vec::len), Some(MAX_REPLY));
        assert_eq!(reply["dropped"], CAPACITY - MAX_REPLY);
        assert_eq!(reply["totals"]["a"]["total"], CAPACITY + 500);
        assert_eq!(
            reply["records"][0]["path"].as_str().map(str::len),
            Some(200)
        );
        let last = reply["last_seq"].as_u64().expect("a number");
        assert_eq!(flow.since(last)["records"], json!([]));
    }

    #[test]
    fn hosts_in_flight_are_counted_down_and_the_map_is_bounded() {
        let flow = Flow::default();
        flow.begin("a.test");
        flow.begin("a.test");
        flow.end("a.test");
        assert_eq!(flow.since(0)["in_flight"]["a.test"], 1);
        flow.end("a.test");
        assert_eq!(flow.since(0)["in_flight"], json!({}));
        for n in 0..MAX_HOSTS + 10 {
            flow.begin(&format!("h{n}"));
        }
        assert_eq!(lock(&flow.0).in_flight.len(), MAX_HOSTS);
    }

    #[test]
    fn outcomes_separate_refusals_from_errors() {
        assert_eq!(outcome(200, 1.0, true), "ok");
        assert_eq!(outcome(200, 999.0, true), "slow");
        assert_eq!(outcome(500, 1.0, true), "error");
        assert_eq!(outcome(503, 1.0, true), "refused");
        assert_eq!(outcome(404, 1.0, false), "refused");
    }
}
