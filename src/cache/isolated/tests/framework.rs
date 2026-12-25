//! The store as the default one, in memory.

use laravel::cache;
use laravel::rate_limit::{self, Limit};
use laravel::time::ToSpan as _;

use super::*;

#[laravel::test]
async fn every_check_of_the_suite_holds_in_memory() {
    app("memory").scope(async || suite::all("m").await).await;
}

#[laravel::test]
async fn outside_a_tenant_every_call_is_refused_and_names_the_way_out() {
    app("memory")
        .scope(async || {
            let refused = [
                cache::get::<u8>("k").await.err(),
                cache::many::<u8>(["k"]).await.err(),
                cache::put("k", 1, 1.minute()).await.err(),
                cache::put_many([("k", 1)], 1.minute()).await.err(),
                cache::add("k", 1, 1.minute()).await.err(),
                cache::increment("k", 1).await.err(),
                cache::increment_or_add("k", 1, 1.minute()).await.err(),
                cache::touch("k", 1.minute()).await.err(),
                cache::forget("k").await.err(),
                cache::flush().await.err(),
                cache::lock("k", 1.minute()).unwrap().acquire().await.err(),
                cache::lock("k", 1.minute())
                    .unwrap()
                    .is_locked()
                    .await
                    .err(),
                cache::lock("k", 1.minute())
                    .unwrap()
                    .force_release()
                    .await
                    .err(),
                rate_limit::attempt("k", Limit::per_hour(1)).await.err(),
                rate_limit::check("k", Limit::per_hour(1)).await.err(),
                // The worker's keys too, as long as the application has not allowed them.
                cache::get::<String>("laravel:queue-restart").await.err(),
            ];
            for (call, error) in refused.into_iter().enumerate() {
                let text = error.unwrap_or_else(|| panic!("call {call} went through"));
                assert!(
                    text.to_string().contains("cache::store(\"central\")"),
                    "{text}"
                );
            }
        })
        .await;
}

#[laravel::test]
async fn a_marker_that_is_no_tenant_id_is_refused() {
    app("memory")
        .scope(async || {
            for marker in ["", "a:b", "A", "../a"] {
                let put = at(Some(marker), cache::put("k", 1, 1.minute())).await;
                assert!(put.is_err(), "{marker:?}");
                let put = at(Some(marker), in_central_cache(cache::get::<u8>("k"))).await;
                assert!(put.is_err(), "{marker:?} is not central either");
            }
        })
        .await;
}

/// The marker says `a`, the default connection is `b`'s, or there is only a connection.
#[laravel::test]
async fn a_marker_and_a_connection_that_disagree_are_refused() {
    app("memory")
        .scope(async || {
            let get = || in_central_cache(cache::get::<u8>("k"));
            for (marker, connection, allowed) in [
                (Some("a"), "tenant:a", true),
                (Some("a"), "tenant:b", false),
                (Some("a"), "seed:tenant:b", false),
                (None, "tenant:b", false),
                (None, "seed:tenant:b", false),
            ] {
                let found = at(marker, laravel::db::using_connection(connection, get())).await;
                assert_eq!(found.is_ok(), allowed, "{marker:?} on {connection}");
            }
        })
        .await;
}

#[laravel::test]
async fn central_code_has_entries_of_its_own() {
    app("memory")
        .scope(async || {
            let central = cache::store("central").unwrap();
            central.put("k", "C", 1.minute()).await.unwrap();
            let get = || cache::get::<String>("k");
            assert_eq!(in_central_cache(get()).await.unwrap().as_deref(), Some("C"));
            // In a tenant the wrapper changes nothing.
            assert_eq!(at(Some("a"), in_central_cache(get())).await.unwrap(), None);
            at(Some("a"), cache::put("k", "A", 1.minute()))
                .await
                .unwrap();
            assert_eq!(
                central.get::<String>("k").await.unwrap().as_deref(),
                Some("C")
            );
        })
        .await;
}

/// A memo belongs to one context, and a context to one tenant.
#[laravel::test]
async fn a_memo_is_not_seen_by_another_tenant() {
    app("memory")
        .scope(async || {
            let read = || async { cache::memo()?.get::<String>("k").await };
            at(Some("a"), async {
                cache::put("k", "A", 1.minute()).await.unwrap();
                assert_eq!(read().await.unwrap().as_deref(), Some("A"));
                assert_eq!(at(Some("b"), read()).await.unwrap(), None);
                assert_eq!(read().await.unwrap().as_deref(), Some("A"));
            })
            .await;
            assert!(read().await.is_err());
        })
        .await;
}

/// `flexible` answers with the old value and makes the new one in a background task.
#[laravel::test]
async fn a_background_refresh_writes_to_the_tenant_that_asked() {
    app("memory")
        .scope(async || {
            let ask = |value: &'static str| {
                let value = move || async move { Ok(value.to_owned()) };
                cache::flexible("f", Duration::ZERO, 1.minute(), value)
            };
            assert_eq!(at(Some("b"), ask("b1")).await.unwrap(), "b1");
            assert_eq!(at(Some("a"), ask("a1")).await.unwrap(), "a1");
            assert_eq!(at(Some("a"), ask("a2")).await.unwrap(), "a1");
            let get = || cache::get::<String>("f");
            for _ in 0..500 {
                if at(Some("a"), get()).await.unwrap().as_deref() == Some("a2") {
                    break;
                }
                laravel::task::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(at(Some("a"), get()).await.unwrap().as_deref(), Some("a2"));
            assert_eq!(at(Some("b"), get()).await.unwrap().as_deref(), Some("b1"));
        })
        .await;
}

/// The caller goes away while it holds the lock; the framework releases it in the background.
#[laravel::test]
async fn a_dropped_guard_releases_its_own_tenants_lock() {
    app("memory")
        .scope(async || {
            let lock = || cache::lock("job", 1.minute()).unwrap();
            let other = lock();
            assert!(at(Some("b"), other.acquire()).await.unwrap());
            let held = at(Some("a"), async {
                lock()
                    .get(|| std::future::pending::<laravel::Result<()>>())
                    .await
            });
            let stopped = tokio::time::timeout(Duration::from_millis(50), held).await;
            assert!(stopped.is_err());
            for _ in 0..500 {
                if !at(Some("a"), lock().is_locked()).await.unwrap() {
                    break;
                }
                laravel::task::sleep(Duration::from_millis(10)).await;
            }
            assert!(!at(Some("a"), lock().is_locked()).await.unwrap());
            assert!(at(Some("b"), other.is_owned()).await.unwrap());
        })
        .await;
}

#[laravel::test]
async fn junk_in_place_of_a_generation_is_replaced() {
    app("memory")
        .scope(async || {
            let store = bare();
            let key = store.keys.generation(&space("a"));
            let ttl = Duration::from_secs(60);
            on!(store, inner => inner.put(&key, "junk".to_owned(), ttl)).unwrap();
            let get = || at(Some("a"), store.get("app_k"));
            assert_eq!(get().await.unwrap(), None);
            at(Some("a"), store.put("app_k", "1".to_owned(), ttl))
                .await
                .unwrap();
            assert_eq!(get().await.unwrap().as_deref(), Some("1"));
        })
        .await;
}
