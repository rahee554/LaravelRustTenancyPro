//! Tenant cache isolation on a live Redis server, through the framework's `redis` cache store.
//!
//! The tenant layer adds the namespace itself and the framework adds the application prefix, so
//! the same code runs on any store. This test proves it on Redis. It needs a server, so it is
//! ignored by default:
//!
//! ```text
//! REDIS_URL=redis://127.0.0.1:6379 \
//!   cargo test --features redis --lib cache::tests::redis -- --ignored
//! ```

use super::*;

#[laravel::test]
#[ignore = "needs a live Redis server; set REDIS_URL, then run with --ignored"]
async fn clearing_one_tenant_on_redis_leaves_the_others_intact() {
    let app = laravel::Application::configure()
        .try_create()
        .expect("application builds");
    app.scope(async move || {
        let store = laravel::cache::store("redis").expect("redis store is configured");
        let backend = RepositoryBackend::new(store);
        // A unique id per run, so a leftover key from an earlier run cannot satisfy an assertion.
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let (a, b) = (
            tid(&format!("redis-a-{run}")),
            tid(&format!("redis-b-{run}")),
        );
        let (cache_a, cache_b) = (
            TenantCache::for_id(&backend, &a),
            TenantCache::for_id(&backend, &b),
        );

        cache_a.put("k", "A".into(), MINUTE).await.unwrap();
        cache_b.put("k", "B".into(), MINUTE).await.unwrap();
        assert_eq!(cache_a.get("k").await.unwrap().as_deref(), Some("A"));
        assert_eq!(cache_b.get("k").await.unwrap().as_deref(), Some("B"));

        cache_a.clear().await.unwrap();
        assert_eq!(cache_a.get("k").await.unwrap(), None);
        assert_eq!(cache_b.get("k").await.unwrap().as_deref(), Some("B"));

        // `clear` writes a new generation, so remove both generation keys to leave nothing behind.
        backend.forget(&generation_key(&a)).await.unwrap();
        backend.forget(&generation_key(&b)).await.unwrap();
    })
    .await;
}
