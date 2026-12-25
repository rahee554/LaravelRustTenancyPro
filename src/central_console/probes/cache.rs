//! `TenantCache` over one of the application's cache stores, for one tenant: its own value comes
//! back under a name every tenant writes, the bare name stays unused, and another tenant's value
//! is not reachable. [`load`] times the same operations for the store comparison.

use std::time::{Duration, Instant};

use laravel::cache::Repository;
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use crate::cache::{RepositoryBackend, TenantCache};
use crate::central_console::budget::{self, IN_REQUEST};
use crate::central_console::state::{marker, query, state};
use crate::central_console::stats::{self, Checks, MAX_C, MAX_N, bounded, brief};

const NAME: &str = "tenancy-pro-console";
const TTL: Duration = Duration::from_secs(600);

/// The store asked for: one of the application's own, by name.
fn store_name(request: &Request) -> String {
    let name = query(request, "store").unwrap_or("memory");
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if !name.is_empty() && name.len() <= 64 && name.chars().all(plain) {
        name.to_owned()
    } else {
        "memory".to_owned()
    }
}

/// Opens the store, or says why it cannot be tested here.
async fn open(name: &str) -> Result<Repository, String> {
    let redis = laravel::config()
        .cache
        .stores
        .get(name)
        .is_some_and(|store| store.driver() == "redis");
    if redis && !state().await.map_err(brief)?.redis {
        return Err("REDIS_URL is not set, so there is no Redis server to test".to_owned());
    }
    laravel::cache::store(name).map_err(|e| format!("the `{name}` store: {}", brief(e)))
}

async fn raw(repo: &Repository, key: &str) -> Option<String> {
    repo.get::<String>(key).await.ok().flatten()
}

/// `POST /probe/cache?store=&peer=`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let store = store_name(&request);
    let repo = match open(&store).await {
        Ok(repo) => repo,
        Err(reason) => return Ok(probe.skipped(&reason)),
    };
    let mut checks = Checks::default();
    let backend = RepositoryBackend::new(repo.clone());
    let cache = TenantCache::new(&backend, &probe.scope);
    let (own, prefix) = (marker(&probe.id), format!("{}-", probe.id));
    if let Err(error) = cache.put(NAME, own, TTL).await {
        checks.add("store_answers", false, format!("{store}: {}", brief(error)));
        return Ok(probe.answer(checks, json!({ "store": store })));
    }
    checks.add("store_answers", true, store.clone());

    let read = cache
        .get(NAME)
        .await
        .map_err(|e| laravel::Error::msg(e.to_string()))?;
    checks.add(
        "own_value",
        read.as_deref().is_some_and(|v| v.starts_with(&prefix)),
        read.unwrap_or_else(|| "nothing came back".to_owned()),
    );
    let bare = raw(&repo, NAME).await;
    checks.add(
        "plain_name_unused",
        bare.is_none(),
        "the value is stored under a key of this tenant only",
    );
    let generation = raw(&repo, &format!("tenant:{}:gen", probe.id)).await;
    let stored = match &generation {
        Some(g) => raw(&repo, &format!("tenant:{}:g{g}:{NAME}", probe.id)).await,
        None => None,
    };
    checks.add(
        "stored_under_tenant_key",
        stored.as_deref().is_some_and(|v| v.starts_with(&prefix)),
        format!("found under this tenant's key: {}", stored.is_some()),
    );
    if let Some(peer) = query(&request, "peer").filter(|p| !p.is_empty() && *p != probe.id) {
        let theirs = raw(&repo, &format!("tenant:{peer}:gen")).await;
        let value = match &theirs {
            Some(g) => raw(&repo, &format!("tenant:{peer}:g{g}:{NAME}")).await,
            None => None,
        };
        let separate = theirs.is_none() || theirs != generation;
        let clean = value.is_none_or(|v| !v.starts_with(&prefix));
        checks.add(
            "other_tenant_separate",
            separate && clean,
            format!("{peer} has its own keys and none of this tenant's values"),
        );
    }
    Ok(probe.answer(checks, json!({ "store": store })))
}

/// `POST /probe/cache-load?store=&n=&c=`: `n` rounds of a write and a read of this tenant's own
/// value. A value of another tenant counts as wrong.
pub(super) async fn load(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let store = store_name(&request);
    let repo = match open(&store).await {
        Ok(repo) => repo,
        Err(reason) => return Ok(probe.skipped(&reason)),
    };
    let n = bounded(query(&request, "n"), 200, MAX_N);
    let c = bounded(query(&request, "c"), 4, MAX_C);
    let backend = RepositoryBackend::new(repo);
    let cache = TenantCache::new(&backend, &probe.scope);
    let (cache, id) = (&cache, probe.id.as_str());
    let batch = budget::run(n, c, IN_REQUEST, None, move |i| async move {
        let (name, value) = (format!("console-load-{}", i % 50), format!("{id}-{i}"));
        let began = Instant::now();
        let written = cache.put(&name, value, TTL).await.map_err(brief);
        let write_ms = began.elapsed().as_secs_f64() * 1000.0;
        let began = Instant::now();
        let read = cache.get(&name).await.map_err(brief);
        let read_ms = began.elapsed().as_secs_f64() * 1000.0;
        let right = written.and(read).map(|value| {
            // Another round may have replaced the value; it must still be this tenant's.
            value.is_some_and(|v| v.starts_with(&format!("{id}-")))
        });
        (write_ms, read_ms, right)
    })
    .await;
    let good = || batch.results.iter().filter(|(_, _, right)| right.is_ok());
    let writes: Vec<f64> = good().map(|(w, _, _)| *w).collect();
    let reads: Vec<f64> = good().map(|(_, r, _)| *r).collect();
    let errors: Vec<&String> = batch
        .results
        .iter()
        .filter_map(|(_, _, right)| right.as_ref().err())
        .collect();
    let wrong = batch
        .results
        .iter()
        .filter(|(_, _, right)| *right == Ok(false))
        .count();
    let mut row = json!({
        "tenant": probe.id,
        "store": store,
        "errors": errors.len(),
        "wrong_tenant": wrong,
        "first_error": errors.first(),
        "passed": budget::passed(batch.done(), errors.len(), wrong),
        "ops_per_sec": stats::ops_per_sec(writes.len() + reads.len(), batch.total_ms),
        "reads": stats::kind(&reads, batch.total_ms),
        "writes": stats::kind(&writes, batch.total_ms),
    });
    batch.describe(&mut row, None);
    Ok(Json(row))
}
