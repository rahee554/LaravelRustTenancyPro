//! Adapter from the framework's cache `Repository` to [`CacheBackend`].
//!
//! The repository adds the application's cache prefix itself
//! (`laravel-rust-cache-0.5.0/src/cache/repository.rs:685-687`). Its methods panic outside an
//! application context (`get` `:118`, `put` `:206`, `add` `:297`), so call this from a request,
//! command or job.
//!
//! Do not wrap a memoized repository (`Repository::memo()`). A memo keeps every read, misses
//! included, for the rest of the request context (`repository.rs:82-107`, `:713-732`). A
//! `clear` from another process, or a new generation written by one, would then not be seen
//! until the request ends, and this request could read entries the clear should have hidden.
//!
//! With a `failover` store, a `clear` made while the first store is down reaches only the next
//! one. When the first store returns, that tenant's earlier entries are readable again until they
//! expire.

use std::time::Duration;

use laravel::cache::Repository;

use super::CacheBackend;
use super::generation::INVALID;

/// A framework cache store used as the tenancy cache backend.
///
/// Do not wrap a memoized repository (`Repository::memo()`): a memo keeps reads for the rest of
/// the request, so a `clear` from another process is not seen until the request ends.
#[derive(Clone)]
pub struct RepositoryBackend(Repository);

impl RepositoryBackend {
    /// Wraps a repository, for example `laravel::cache::store("redis")?`.
    pub fn new(repository: Repository) -> Self {
        Self(repository)
    }
}

impl CacheBackend for RepositoryBackend {
    type Error = laravel::Error;

    async fn get(&self, key: &str) -> Result<Option<String>, Self::Error> {
        self.0.get::<String>(key).await
    }

    /// A value that is present but not a string (a number or object another process stored)
    /// makes the typed read fail with a decode error. `has` tells that apart from a store
    /// failure: when the key is there, the value is reported as `INVALID` so it is replaced.
    /// When the store itself failed, the original error is returned. A transient failure that
    /// clears between the two reads at worst replaces a good generation, which is a miss only.
    async fn get_generation(&self, key: &str) -> Result<Option<String>, Self::Error> {
        match self.0.get::<String>(key).await {
            Ok(found) => Ok(found),
            Err(err) => match self.0.has(key).await {
                Ok(true) => Ok(Some(INVALID.to_owned())),
                _ => Err(err),
            },
        }
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> Result<(), Self::Error> {
        self.0.put(key, value, store_ttl(ttl)).await
    }

    async fn forget(&self, key: &str) -> Result<bool, Self::Error> {
        self.0.forget(key).await
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> Result<bool, Self::Error> {
        self.0.add(key, value, store_ttl(ttl)).await
    }
}

/// Stores count whole milliseconds (Redis `PX`), and `PX 0` is an error or an instant expiry. A
/// non-zero TTL below 1 ms is raised to 1 ms; zero stays zero.
fn store_ttl(ttl: Duration) -> Duration {
    if ttl.is_zero() {
        ttl
    } else {
        ttl.max(Duration::from_millis(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_millisecond_ttls_round_up_to_one_millisecond() {
        let one = Duration::from_millis(1);
        assert_eq!(store_ttl(Duration::from_nanos(1)), one);
        assert_eq!(store_ttl(Duration::from_micros(999)), one);
        assert_eq!(store_ttl(one), one);
        assert_eq!(store_ttl(Duration::from_secs(5)), Duration::from_secs(5));
        assert_eq!(store_ttl(Duration::ZERO), Duration::ZERO);
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use crate::cache::{GENERATION_TTL, TenantCache, generation_key};
    use crate::tenant::TenantId;
    use std::future::Future;

    const MINUTE: Duration = Duration::from_secs(60);

    /// Runs `body` inside a booted application with its default (in-memory) cache store.
    async fn in_app<F, Fut>(body: F)
    where
        F: FnOnce(RepositoryBackend) -> Fut,
        Fut: Future<Output = ()>,
    {
        let app = laravel::Application::configure()
            .try_create()
            .expect("application builds");
        app.scope(async move || {
            let manager = laravel::cache::manager();
            manager.add_store("tenancy-test", laravel::cache::MemoryStore::default());
            let store = manager.store("tenancy-test").expect("memory store");
            body(RepositoryBackend::new(store)).await;
        })
        .await;
    }

    fn tid(id: &str) -> TenantId {
        TenantId::new(id).unwrap()
    }

    #[laravel::test]
    async fn tenants_are_isolated_through_a_real_framework_store() {
        in_app(async |backend| {
            let (a, b) = (tid("acme"), tid("globex"));
            let cache_a = TenantCache::for_id(&backend, &a);
            cache_a.put("k", "A".into(), MINUTE).await.unwrap();
            assert_eq!(
                TenantCache::for_id(&backend, &b).get("k").await.unwrap(),
                None
            );
            assert_eq!(cache_a.get("k").await.unwrap().as_deref(), Some("A"));
            cache_a.clear().await.unwrap();
            assert_eq!(cache_a.get("k").await.unwrap(), None);
        })
        .await;
    }

    #[laravel::test]
    async fn a_non_string_generation_is_replaced_not_fatal() {
        in_app(async |backend| {
            let a = tid("acme");
            let key = generation_key(&a);
            let object = std::collections::HashMap::from([("n", 1u32)]);
            for step in 0..2 {
                if step == 0 {
                    backend.0.put(&key, 5u64, GENERATION_TTL).await.unwrap();
                } else {
                    backend.0.put(&key, &object, GENERATION_TTL).await.unwrap();
                }
                assert!(backend.get(&key).await.is_err(), "typed read must fail");
                let cache = TenantCache::for_id(&backend, &a);
                cache.put("k", "v".into(), MINUTE).await.unwrap();
                assert_eq!(cache.get("k").await.unwrap().as_deref(), Some("v"));
                let stored = backend.get(&key).await.unwrap().unwrap();
                assert!(crate::cache::generation::is_valid(&stored));
            }
        })
        .await;
    }
}
