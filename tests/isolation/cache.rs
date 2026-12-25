//! Tenant-namespaced cache. One tenant reads and writes only its own keys, and clearing one tenant
//! leaves every other tenant's values in place.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use laravel_rust_tenancy_pro::cache::{CacheBackend, CacheError, TenantCache};

use super::support::{ACME, GLOBEX, VALUE_ACME, VALUE_GLOBEX, active_context, block_on, scope_of};

/// An in-memory backend that also records every key it was asked to touch.
#[derive(Default)]
struct Store {
    values: Mutex<HashMap<String, String>>,
    keys: Mutex<Vec<String>>,
}

impl Store {
    fn note(&self, key: &str) {
        self.keys.lock().unwrap().push(key.to_owned());
    }

    fn all_keys(&self) -> Vec<String> {
        self.keys.lock().unwrap().clone()
    }
}

impl CacheBackend for Store {
    type Error = String;

    async fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.note(key);
        Ok(self.values.lock().unwrap().get(key).cloned())
    }

    async fn put(&self, key: &str, value: String, _ttl: Duration) -> Result<(), String> {
        self.note(key);
        self.values.lock().unwrap().insert(key.to_owned(), value);
        Ok(())
    }

    async fn forget(&self, key: &str) -> Result<bool, String> {
        self.note(key);
        Ok(self.values.lock().unwrap().remove(key).is_some())
    }

    async fn add(&self, key: &str, value: String, _ttl: Duration) -> Result<bool, String> {
        self.note(key);
        let mut values = self.values.lock().unwrap();
        if values.contains_key(key) {
            return Ok(false);
        }
        values.insert(key.to_owned(), value);
        Ok(true)
    }
}

const TTL: Duration = Duration::from_secs(60);

#[test]
fn tenant_reads_only_its_own_value_for_the_same_name() {
    let store = Store::default();
    let acme_ctx = active_context(ACME);
    let globex_ctx = active_context(GLOBEX);
    let acme_scope = scope_of(&acme_ctx);
    let globex_scope = scope_of(&globex_ctx);
    let acme = TenantCache::new(&store, &acme_scope);
    let globex = TenantCache::new(&store, &globex_scope);

    block_on(acme.put("profile", VALUE_ACME.to_owned(), TTL)).unwrap();
    assert_eq!(
        block_on(acme.get("profile")).unwrap().as_deref(),
        Some(VALUE_ACME),
        "positive: acme reads its own value"
    );
    assert_eq!(
        block_on(globex.get("profile")).unwrap(),
        None,
        "leak: globex read acme's value under the same name"
    );

    block_on(globex.put("profile", VALUE_GLOBEX.to_owned(), TTL)).unwrap();
    assert_eq!(
        block_on(acme.get("profile")).unwrap().as_deref(),
        Some(VALUE_ACME)
    );
    assert_eq!(
        block_on(globex.get("profile")).unwrap().as_deref(),
        Some(VALUE_GLOBEX)
    );
}

#[test]
fn every_key_a_tenant_touches_is_inside_its_own_namespace() {
    let store = Store::default();
    let acme_ctx = active_context(ACME);
    let acme_scope = scope_of(&acme_ctx);
    let acme = TenantCache::new(&store, &acme_scope);
    block_on(acme.put("profile", VALUE_ACME.to_owned(), TTL)).unwrap();
    block_on(acme.get("profile")).unwrap();
    block_on(acme.forget("profile")).unwrap();
    block_on(acme.clear()).unwrap();

    let keys = store.all_keys();
    assert!(!keys.is_empty(), "the test must exercise the backend");
    for key in &keys {
        assert!(
            key.starts_with("tenant:acme:"),
            "key escapes acme's namespace: {key}"
        );
        assert!(
            !key.contains("globex"),
            "leak: globex appears in acme key {key}"
        );
    }
}

#[test]
fn clearing_one_tenant_keeps_every_other_tenants_values() {
    let store = Store::default();
    let acme_ctx = active_context(ACME);
    let globex_ctx = active_context(GLOBEX);
    let acme_scope = scope_of(&acme_ctx);
    let globex_scope = scope_of(&globex_ctx);
    let acme = TenantCache::new(&store, &acme_scope);
    let globex = TenantCache::new(&store, &globex_scope);
    block_on(acme.put("profile", VALUE_ACME.to_owned(), TTL)).unwrap();
    block_on(globex.put("profile", VALUE_GLOBEX.to_owned(), TTL)).unwrap();

    block_on(acme.clear()).unwrap();
    assert_eq!(
        block_on(acme.get("profile")).unwrap(),
        None,
        "positive: acme cleared"
    );
    assert_eq!(
        block_on(globex.get("profile")).unwrap().as_deref(),
        Some(VALUE_GLOBEX),
        "leak: acme's clear removed globex's value"
    );

    // After a clear, acme's new writes are readable again: the clear is a generation bump.
    block_on(acme.put("profile", "fresh".to_owned(), TTL)).unwrap();
    assert_eq!(
        block_on(acme.get("profile")).unwrap().as_deref(),
        Some("fresh")
    );
}

#[test]
fn forgetting_a_key_is_tenant_local() {
    let store0 = Store::default();
    let c0 = active_context(ACME);
    let s0 = scope_of(&c0);
    let own = TenantCache::new(&store0, &s0);
    block_on(own.put("k", "v".to_owned(), TTL)).unwrap();
    assert!(
        block_on(own.forget("k")).unwrap(),
        "positive control: own key is forgotten"
    );
    let store = Store::default();
    let acme_ctx = active_context(ACME);
    let globex_ctx = active_context(GLOBEX);
    let acme_scope = scope_of(&acme_ctx);
    let globex_scope = scope_of(&globex_ctx);
    let acme = TenantCache::new(&store, &acme_scope);
    let globex = TenantCache::new(&store, &globex_scope);
    block_on(globex.put("session-hint", VALUE_GLOBEX.to_owned(), TTL)).unwrap();

    assert!(
        !block_on(acme.forget("session-hint")).unwrap(),
        "acme has no such key"
    );
    assert_eq!(
        block_on(globex.get("session-hint")).unwrap().as_deref(),
        Some(VALUE_GLOBEX),
        "leak: acme's forget reached globex's key"
    );
}

#[test]
fn a_crafted_name_cannot_address_another_tenants_namespace() {
    let store0 = Store::default();
    let c0 = active_context(ACME);
    let s0 = scope_of(&c0);
    let own = TenantCache::new(&store0, &s0);
    block_on(own.put("x", "v".to_owned(), TTL)).unwrap();
    assert_eq!(
        block_on(own.get("x")).unwrap().as_deref(),
        Some("v"),
        "positive control"
    );
    let store = Store::default();
    let acme_ctx = active_context(ACME);
    let globex_ctx = active_context(GLOBEX);
    let acme_scope = scope_of(&acme_ctx);
    let globex_scope = scope_of(&globex_ctx);
    let acme = TenantCache::new(&store, &acme_scope);
    let globex = TenantCache::new(&store, &globex_scope);
    block_on(globex.put("x", VALUE_GLOBEX.to_owned(), TTL)).unwrap();

    // Names that spell out another tenant's key layout stay inside acme's prefix.
    for crafted in ["tenant:globex:x", "../tenant:globex:x", "tenant:globex:gen"] {
        let _ = block_on(acme.put(crafted, "pwned".to_owned(), TTL));
    }
    assert_eq!(
        block_on(globex.get("x")).unwrap().as_deref(),
        Some(VALUE_GLOBEX),
        "leak: a crafted name overwrote globex's value"
    );
    assert_eq!(block_on(globex.get("tenant:globex:x")).unwrap(), None);
}

#[test]
fn invalid_names_are_refused_before_any_backend_call() {
    let store0 = Store::default();
    let c0 = active_context(ACME);
    let s0 = scope_of(&c0);
    assert!(
        block_on(TenantCache::new(&store0, &s0).put("ok", "v".to_owned(), TTL)).is_ok(),
        "positive control"
    );
    let store = Store::default();
    let acme_ctx = active_context(ACME);
    let acme_scope = scope_of(&acme_ctx);
    let acme = TenantCache::new(&store, &acme_scope);
    assert!(matches!(
        block_on(acme.get("")),
        Err(CacheError::InvalidKey)
    ));
    let long = "k".repeat(201);
    assert!(matches!(
        block_on(acme.get(&long)),
        Err(CacheError::InvalidKey)
    ));
    assert!(
        store.all_keys().is_empty(),
        "a refused name must not reach the backend"
    );
}
