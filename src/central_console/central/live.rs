//! Live numbers the page polls: per tenant the requests in flight, operations done, errors,
//! latency percentiles, operations per second, status and pool lease; an event log (newest first)
//! and the tenant by test result grid.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use laravel::http::Json;
use serde_json::{Value, json};

use super::tenants;
use crate::central_console::state::{lock, state};
use crate::central_console::stats::{Checks, percentile, round};
use crate::pool::PoolBudget;
use crate::registry::TenantRegistry;
use crate::tenant::TenantId;

const LATENCY_WINDOW: usize = 1000;
const COMPLETION_WINDOW: usize = 5000;
const EVENTS: usize = 300;
const EVENTS_IN_REPLY: usize = 120;
const DETAIL_CHARS: usize = 200;

#[derive(Default)]
struct TenantLive {
    in_flight: u64,
    ops: u64,
    errors: u64,
    status: &'static str,
    feature: String,
    latencies: VecDeque<f64>,
    completions: VecDeque<Instant>,
}

struct Inner {
    started: Instant,
    tenants: BTreeMap<String, TenantLive>,
    events: VecDeque<Value>,
    grid: BTreeMap<String, BTreeMap<String, Value>>,
}

/// The live numbers of one application.
pub(crate) struct Live(Mutex<Inner>);

impl Default for Live {
    fn default() -> Self {
        Self(Mutex::new(Inner {
            started: Instant::now(),
            tenants: BTreeMap::new(),
            events: VecDeque::new(),
            grid: BTreeMap::new(),
        }))
    }
}

/// `pass`, `fail` or `not_tested`, as the page names results.
pub(crate) fn status_of(checks: &Checks) -> &'static str {
    if checks.all_pass() {
        "pass"
    } else if checks.0.iter().any(|check| check["pass"] == false) {
        "fail"
    } else {
        "not_tested"
    }
}

impl Live {
    /// A run of `feature` starts for `tenant`.
    pub(crate) fn begin(&self, tenant: &str, feature: &str) {
        let mut inner = lock(&self.0);
        let entry = inner.tenants.entry(tenant.to_owned()).or_default();
        entry.status = "running";
        feature.clone_into(&mut entry.feature);
    }

    pub(crate) fn op_started(&self, tenant: &str) {
        let mut inner = lock(&self.0);
        inner
            .tenants
            .entry(tenant.to_owned())
            .or_default()
            .in_flight += 1;
    }

    pub(crate) fn op_finished(&self, tenant: &str, ms: f64, ok: bool) {
        let mut inner = lock(&self.0);
        let entry = inner.tenants.entry(tenant.to_owned()).or_default();
        entry.in_flight = entry.in_flight.saturating_sub(1);
        entry.ops += 1;
        entry.errors += u64::from(!ok);
        entry.latencies.push_back(ms);
        if entry.latencies.len() > LATENCY_WINDOW {
            entry.latencies.pop_front();
        }
        entry.completions.push_back(Instant::now());
        if entry.completions.len() > COMPLETION_WINDOW {
            entry.completions.pop_front();
        }
    }

    /// Ends a run: the tenant's light and its square in the grid.
    pub(crate) fn finish(&self, tenant: &str, square: &str, status: &'static str, summary: Value) {
        let mut inner = lock(&self.0);
        if let Some(entry) = inner.tenants.get_mut(tenant) {
            entry.status = status;
        }
        inner.grid.entry(tenant.to_owned()).or_default().insert(
            square.to_owned(),
            json!({ "pass": status == "pass", "summary": summary }),
        );
    }

    /// One line of the event log. `pass` is `null` for something that was not tested.
    pub(crate) fn event(&self, tenant: &str, check: &str, pass: Value, ms: f64, detail: &str) {
        let mut inner = lock(&self.0);
        let at = inner.started.elapsed().as_secs_f64() * 1000.0;
        inner.events.push_front(json!({
            "at_ms": round(at), "tenant": tenant, "check": check, "pass": pass, "ms": round(ms),
            "detail": detail.chars().take(DETAIL_CHARS).collect::<String>(),
        }));
        inner.events.truncate(EVENTS);
    }

    /// One event per check of `feature`.
    pub(crate) fn checks(&self, tenant: &str, feature: &str, checks: &Checks, ms: f64) {
        for check in &checks.0 {
            let name = check["name"].as_str().unwrap_or("?");
            let detail = check["detail"].as_str().unwrap_or("");
            let pass = check["pass"].clone();
            self.event(tenant, &format!("{feature}/{name}"), pass, ms, detail);
        }
    }

    /// Forgets counters, events and results.
    pub(crate) fn reset(&self) {
        let mut inner = lock(&self.0);
        inner.tenants.clear();
        inner.events.clear();
        inner.grid.clear();
    }

    fn tenant_row(&self, id: &str) -> Value {
        let mut inner = lock(&self.0);
        let now = Instant::now();
        let entry = inner.tenants.entry(id.to_owned()).or_default();
        while entry
            .completions
            .front()
            .is_some_and(|at| now.duration_since(*at) > Duration::from_secs(1))
        {
            entry.completions.pop_front();
        }
        let mut sorted: Vec<f64> = entry.latencies.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        json!({
            "status": if entry.status.is_empty() { "idle" } else { entry.status },
            "feature": entry.feature, "in_flight": entry.in_flight, "ops": entry.ops,
            "errors": entry.errors, "ops_per_sec": entry.completions.len(),
            "p50": round(percentile(&sorted, 0.50)),
            "p95": round(percentile(&sorted, 0.95)),
            "p99": round(percentile(&sorted, 0.99)),
        })
    }
}

/// `GET /tests/api/live`.
pub(crate) async fn show() -> laravel::Result<Json<Value>> {
    let state = state().await?;
    // Both are in the container when tenancy itself, or the demo, registered them.
    let pools = laravel::resolve::<PoolBudget>().await.ok();
    let registry = laravel::resolve::<TenantRegistry>().await.ok();
    let mut out = Vec::new();
    for tenant in tenants::all(&state).await? {
        let mut row = state.live.tenant_row(&tenant.id);
        row["tenant"] = json!(tenant.id);
        row["host"] = json!(tenant.host);
        row["engine"] = json!(tenant.engine);
        row["registry_status"] = json!(tenant.status);
        row["connection"] = json!(format!("tenant:{}", tenant.id));
        if let (Some(pools), Ok(id)) = (&pools, TenantId::new(tenant.id.clone())) {
            row["pool_open"] = json!(pools.is_open(&id));
            row["pool_leases"] = json!(pools.leases(&id));
            row["pool_max_connections"] = json!(pools.limits().max_connections());
        }
        out.push(row);
    }
    let pool = pools.map(|pools| {
        let (stats, limits) = (pools.stats(), pools.limits());
        json!({
            "open_pools": stats.open_pools, "leased_pools": stats.leased_pools,
            "leases": stats.leases, "reserved_connections": stats.reserved_connections,
            "max_active_pools": limits.max_active_pools(),
            "max_total_connections": limits.max_total_connections(),
            "max_connections": limits.max_connections(),
        })
    });
    let inner = lock(&state.live.0);
    let events: Vec<&Value> = inner.events.iter().take(EVENTS_IN_REPLY).collect();
    Ok(Json(json!({
        "tenants": out,
        "events": events,
        "grid": inner.grid,
        "pool": pool,
        "registry": registry.map(|r| json!({
            "entries": r.entry_count(), "negative_entries": r.negative_entry_count(),
        })),
    })))
}

/// `POST /tests/api/reset`: clears the results on the page. No tenant data is touched.
pub(crate) async fn reset() -> laravel::Result<Json<Value>> {
    state().await?.live.reset();
    Ok(Json(json!({ "reset": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_and_windows_are_bounded() {
        let live = Live::default();
        for n in 0..EVENTS + 50 {
            live.event("a", "x", json!(true), 1.0, &"d".repeat(900));
            live.op_finished("a", n as f64, true);
        }
        for _ in 0..COMPLETION_WINDOW + 10 {
            live.op_finished("a", 1.0, true);
        }
        let inner = lock(&live.0);
        assert_eq!(inner.events.len(), EVENTS);
        assert_eq!(
            inner.events[0]["detail"].as_str().map(str::len),
            Some(DETAIL_CHARS)
        );
        assert_eq!(inner.tenants["a"].latencies.len(), LATENCY_WINDOW);
        assert_eq!(inner.tenants["a"].completions.len(), COMPLETION_WINDOW);
    }

    #[test]
    fn a_result_is_not_tested_only_when_nothing_ran() {
        let mut checks = Checks::default();
        checks.skip("a", "no server");
        assert_eq!(status_of(&checks), "not_tested");
        checks.add("b", true, "");
        assert_eq!(status_of(&checks), "pass");
        checks.add("c", false, "");
        assert_eq!(status_of(&checks), "fail");
    }
}
