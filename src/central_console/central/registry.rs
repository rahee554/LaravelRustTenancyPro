//! The domain lookup with and without the registry cache, in process: how often each side asked
//! the central database, and how long it took. Also an unknown host, and a tenant that changed.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::{Value, json};

use super::live::status_of;
use super::ops::Ctx;
use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::central_console::budget;
use crate::central_console::stats::{self, Checks};
use crate::domain::Domain;
use crate::middleware::resolve_cached;
use crate::plan::Target;
use crate::queue::TenantLoader;
use crate::registry::{RegistryConfig, TenantRegistry};
use crate::resolver::{RequestParts, ResolverKind, build};
use crate::tenant::{Tenant, TenantId};

/// The application's own registry, counting every central query it answers.
struct Counting {
    backend: Arc<dyn TenancyBackend>,
    loader: Arc<dyn TenantLoader>,
    queries: AtomicU64,
}

impl TenancyBackend for Counting {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        self.queries.fetch_add(1, Ordering::Relaxed);
        self.backend.tenant_for_domain(domain)
    }
    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        self.backend.tenant_ids()
    }
    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        self.backend.expected_migrations(target)
    }
    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        self.backend.recorded_migrations(target)
    }
    fn pending_seeders<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        self.backend.pending_seeders(target)
    }
    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Err(BackendError::new("this comparison runs no migrations")) })
    }
}

impl TenantLoader for Counting {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        self.queries.fetch_add(1, Ordering::Relaxed);
        self.loader.load(id)
    }
}

/// `n` lookups of `host`, `c` at once, each expected to give `expect` (`None`: no tenant). Without
/// a registry every lookup starts with an empty one.
async fn phase(
    source: &Counting,
    host: &str,
    expect: Option<&str>,
    n: usize,
    c: usize,
    registry: Option<&TenantRegistry>,
) -> Value {
    source.queries.store(0, Ordering::Relaxed);
    let resolver = build(ResolverKind::Domain, "X-Tenant");
    let parts = RequestParts {
        host: Some(host.to_owned()),
        path: "/".to_owned(),
        ..RequestParts::default()
    };
    let (resolver, parts) = (resolver.as_ref(), &parts);
    let batch = budget::run(n, c, budget::IN_REQUEST, None, move |_| async move {
        let began = Instant::now();
        let fresh = TenantRegistry::default();
        let registry = registry.unwrap_or(&fresh);
        let outcome = resolve_cached(registry, resolver, source, source, parts).await;
        let right = match (&outcome, expect) {
            (Ok(context), Some(id)) => context.tenant().id.as_str() == id,
            (Err(_), None) => true,
            _ => false,
        };
        (began.elapsed().as_secs_f64() * 1000.0, right)
    })
    .await;
    let latencies: Vec<f64> = batch.results.iter().map(|(ms, _)| *ms).collect();
    let mut row = json!({
        "wrong": batch.results.iter().filter(|(_, right)| !right).count(),
        "central_queries": source.queries.load(Ordering::Relaxed),
        "ops_per_sec": stats::ops_per_sec(batch.done(), batch.total_ms),
        "latency_ms": stats::latency(&latencies),
    });
    batch.describe(&mut row, None);
    row
}

/// Runs the comparison for one tenant and answers its row.
pub(super) async fn run(ctx: &Ctx, n: usize, c: usize) -> Value {
    let (Ok(backend), Ok(loader)) = (
        laravel::resolve::<dyn TenancyBackend>().await,
        laravel::resolve::<dyn TenantLoader>().await,
    ) else {
        return json!({
            "status": "not_tested", "failures": [],
            "reason": "the application registered no tenancy backend or tenant loader",
        });
    };
    let source = Counting {
        backend: backend.into(),
        loader: loader.into(),
        queries: AtomicU64::new(0),
    };
    let (source, id, host) = (&source, ctx.tenant.id.as_str(), ctx.tenant.host.as_str());
    let live = &ctx.state.live;
    live.op_started(id);
    let started = Instant::now();
    let registry = TenantRegistry::new(RegistryConfig::default());
    let warm = phase(source, host, Some(id), 1, 1, Some(&registry)).await;
    let with = phase(source, host, Some(id), n, c, Some(&registry)).await;
    let without = phase(source, host, Some(id), n, c, None).await;
    let negative = TenantRegistry::new(RegistryConfig::default());
    let unknown = format!("unknown-{id}.invalid");
    let unknown_with = phase(source, &unknown, None, n, c, Some(&negative)).await;
    let unknown_without = phase(source, &unknown, None, n, c, None).await;
    if let Ok(tenant) = TenantId::new(id) {
        registry.invalidate_tenant(&tenant);
    }
    let after = phase(source, host, Some(id), 1, 1, Some(&registry)).await;

    let queries = |v: &Value| v["central_queries"].as_u64().unwrap_or(u64::MAX);
    let done = |v: &Value| v["done"].as_u64().unwrap_or(0);
    let mut checks = Checks::default();
    checks.add(
        "first_lookup_asks_central",
        queries(&warm) >= 1,
        format!("{} queries", queries(&warm)),
    );
    checks.add(
        "cached_lookups_ask_nothing",
        queries(&with) == 0 && done(&with) > 0,
        format!(
            "{} lookups, {} central queries",
            done(&with),
            queries(&with)
        ),
    );
    checks.add(
        "uncached_lookups_ask_every_time",
        queries(&without) >= done(&without) && done(&without) > 0,
        format!(
            "{} lookups, {} central queries",
            done(&without),
            queries(&without)
        ),
    );
    let wrong: u64 = [&with, &without, &unknown_with, &unknown_without]
        .iter()
        .map(|v| v["wrong"].as_u64().unwrap_or(1))
        .sum();
    checks.add(
        "answers_always_right",
        wrong == 0,
        format!("{wrong} wrong answers"),
    );
    checks.add(
        "unknown_host_remembered",
        queries(&unknown_with) <= 1,
        format!(
            "{} central queries instead of {}",
            queries(&unknown_with),
            queries(&unknown_without)
        ),
    );
    checks.add(
        "changed_tenant_reloaded",
        queries(&after) >= 1,
        "asked again after a change",
    );
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    live.op_finished(id, ms, checks.all_pass());
    live.checks(id, "registry", &checks, ms);
    json!({
        "status": status_of(&checks),
        "requested": with["requested"], "done": with["done"], "stopped_early": with["stopped_early"],
        "note": with["note"], "passed_ops": with["done"], "failed_ops": wrong,
        "total_ms": stats::round(ms),
        "ops_per_sec": with["ops_per_sec"], "latency_ms": with["latency_ms"],
        "compare": {
            "with_cache": with, "without_cache": without,
            "unknown_with_cache": unknown_with, "unknown_without_cache": unknown_without,
        },
        "failures": checks.failed(), "checks": checks.0,
    })
}
