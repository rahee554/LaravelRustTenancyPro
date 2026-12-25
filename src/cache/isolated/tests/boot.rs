//! What the application may keep the entries in, and what it is told when it may not start.

use laravel::config::cache::{DatabaseStore, StoreConfig};
use laravel::config::database::ConnectionConfig;

use super::*;

/// The error of booting with `backend` after `configure`, or `None` when it boots.
async fn boot(backend: &str, configure: impl FnOnce(&mut Config) + 'static) -> Option<String> {
    match builder(backend, configure).try_create() {
        Err(error) => Some(error.to_string()),
        Ok(app) => app.boot().await.err().map(|error| error.to_string()),
    }
}

/// A central connection that is registered and never opened.
fn central(config: &mut Config) {
    let connection = ConnectionConfig::new("mysql://127.0.0.1:1/central");
    config
        .database
        .connections
        .insert("central".into(), connection);
    config.database.default = "central".into();
}

fn database(store: DatabaseStore) -> impl FnOnce(&mut Config) + 'static {
    move |config| {
        central(config);
        config.cache.add_store("database", store);
    }
}

#[laravel::test]
async fn memory_and_database_start_and_the_rest_is_refused_by_name() {
    assert_eq!(boot("memory", |_| {}).await, None);
    assert_eq!(boot("database", central).await, None);
    let named = DatabaseStore::new().connection("central");
    assert_eq!(boot("database", database(named)).await, None);

    for (backend, why) in [
        ("", "needs TENANCY_PRO_CACHE_BACKEND"),
        ("discard", "TENANCY_PRO_CACHE_BACKEND=`discard` is refused"),
        (
            "failover",
            "TENANCY_PRO_CACHE_BACKEND=`failover` is refused",
        ),
        ("tenant", "the driver `tenancy` is not supported"),
        (
            "memcached",
            "TENANCY_PRO_CACHE_BACKEND=`memcached` is refused: no cache store",
        ),
    ] {
        let error = boot(backend, central).await;
        let error = error.unwrap_or_else(|| panic!("`{backend}` started"));
        assert!(error.contains(why), "{backend}: {error}");
    }
    #[cfg(not(feature = "redis"))]
    assert!(
        boot("redis", |_| {})
            .await
            .unwrap()
            .contains("`redis` feature")
    );
    #[cfg(feature = "redis")]
    assert_eq!(boot("redis", |_| {}).await, None);
}

/// A misspelled store would be left out when a tenant is created again.
#[laravel::test]
async fn an_unknown_store_for_tenant_caches_is_refused() {
    let start = |names: &'static str| async move {
        let app = builder("memory", |_| {}).with_env("TENANCY_PRO_TENANT_CACHE_STORES", names);
        match app.try_create() {
            Err(error) => Some(error.to_string()),
            Ok(app) => app.boot().await.err().map(|error| error.to_string()),
        }
    };
    assert_eq!(start(" memory , central,").await, None);
    let error = start("memory,memroy").await.expect("refused");
    assert!(error.contains("names `memroy`"), "{error}");
}

#[laravel::test]
async fn a_database_store_must_be_on_one_central_connection() {
    for store in [
        DatabaseStore::new().connection("tenant:acme"),
        DatabaseStore::new().connection("nowhere"),
        DatabaseStore::new().lock_connection("tenant:acme"),
        DatabaseStore::new().table("cache; drop table tenants"),
        DatabaseStore::new().lock_table("a..b"),
    ] {
        let error = boot("database", database(store.clone())).await;
        assert!(
            error.is_some_and(|e| e.contains("=`database` is refused")),
            "{store:?}"
        );
    }
}

#[laravel::test]
async fn a_failover_store_over_the_tenant_store_is_refused() {
    let error = boot("memory", |config| {
        let failover = StoreConfig::failover(["tenant", "memory"]);
        config.cache.add_store("resilient", failover);
    });
    assert!(error.await.unwrap().contains("`resilient` lists `tenant`"));
}

#[laravel::test]
async fn the_central_store_as_the_default_is_refused() {
    let error = boot("memory", |config| config.cache.default = "central".into());
    assert!(error.await.unwrap().contains("which tenants would share"));
}

#[laravel::test]
async fn a_prefix_that_leaves_no_room_for_the_key_is_refused() {
    let error = boot("memory", |config| config.cache.prefix = "p".repeat(81));
    assert!(error.await.unwrap().contains("CACHE_PREFIX has 81 bytes"));
    let fits = boot("memory", |config| config.cache.prefix = "p".repeat(80));
    assert_eq!(fits.await, None);
}

/// With the longest prefix and the longest id, the longest key still fits the column.
#[test]
fn the_longest_key_fits() {
    let keys = Keys("p".repeat(super::super::keys::MAX_PREFIX));
    let key = keys.value(&space(&"a".repeat(64)), &"0".repeat(32), &"N".repeat(999));
    assert!(key.len() <= 255, "{}", key.len());
}

#[laravel::test]
async fn an_application_that_uses_neither_store_starts_as_before() {
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("TENANCY_PRO_STRICT_MODE", "false")
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .create();
    app.boot().await.expect("starts");
    app.scope(async || {
        laravel::cache::put("k", 1, Duration::from_secs(60))
            .await
            .unwrap();
        let central = laravel::cache::store("central").unwrap();
        let error = central.get::<u8>("k").await.unwrap_err().to_string();
        assert!(error.contains("needs TENANCY_PRO_CACHE_BACKEND"), "{error}");
    })
    .await;
}
