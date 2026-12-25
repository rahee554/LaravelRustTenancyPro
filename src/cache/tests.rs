use super::fake::{Shared, block_on};
use super::*;

fn tid(s: &str) -> TenantId {
    TenantId::new(s).unwrap()
}

const MINUTE: Duration = Duration::from_secs(60);

const _: () = assert!(GENERATION_TTL.as_secs() > MAX_TTL.as_secs());

mod failures;
mod lifecycle;
#[cfg(feature = "redis")]
mod redis;

#[test]
fn canary_tenant_a_value_is_never_returned_for_tenant_b() {
    let store = Shared::default();
    let (a, b) = (tid("acme"), tid("globex"));
    block_on(TenantCache::for_id(&store, &a).put("report", "A-SECRET".into(), MINUTE)).unwrap();
    assert_eq!(
        block_on(TenantCache::for_id(&store, &b).get("report")).unwrap(),
        None
    );
    block_on(TenantCache::for_id(&store, &b).put("report", "B".into(), MINUTE)).unwrap();
    assert_eq!(
        block_on(TenantCache::for_id(&store, &a).get("report"))
            .unwrap()
            .as_deref(),
        Some("A-SECRET")
    );
    assert_eq!(
        block_on(TenantCache::for_id(&store, &b).get("report"))
            .unwrap()
            .as_deref(),
        Some("B")
    );
}

#[test]
fn every_stored_key_carries_the_tenant_namespace() {
    let store = Shared::default();
    let a = tid("acme");
    block_on(TenantCache::for_id(&store, &a).put("k", "v".into(), MINUTE)).unwrap();
    let generation = store.generation_of(&a).unwrap();
    assert_eq!(generation.len(), 32);
    assert!(!generation.contains(':'));
    let mut want = vec![generation_key(&a), format!("tenant:acme:g{generation}:k")];
    want.sort();
    assert_eq!(store.keys(), want);
    assert_eq!(generation_key(&a), "tenant:acme:gen");
}

#[test]
fn clear_removes_only_that_tenants_namespace() {
    let store = Shared::default();
    let (a, b) = (tid("acme"), tid("globex"));
    block_on(store.put("central:settings", "C".into(), MINUTE)).unwrap();
    block_on(TenantCache::for_id(&store, &a).put("k", "A".into(), MINUTE)).unwrap();
    block_on(TenantCache::for_id(&store, &b).put("k", "B".into(), MINUTE)).unwrap();

    block_on(TenantCache::for_id(&store, &a).clear()).unwrap();

    assert_eq!(
        block_on(TenantCache::for_id(&store, &a).get("k")).unwrap(),
        None
    );
    assert_eq!(
        block_on(TenantCache::for_id(&store, &b).get("k"))
            .unwrap()
            .as_deref(),
        Some("B")
    );
    assert_eq!(
        block_on(store.get("central:settings")).unwrap().as_deref(),
        Some("C")
    );
    // A new value after the clear is visible, and the old one stays hidden.
    block_on(TenantCache::for_id(&store, &a).put("k", "A2".into(), MINUTE)).unwrap();
    assert_eq!(
        block_on(TenantCache::for_id(&store, &a).get("k"))
            .unwrap()
            .as_deref(),
        Some("A2")
    );
}

#[test]
fn key_names_cannot_escape_into_another_namespace() {
    let store = Shared::default();
    let (a, b) = (tid("a"), tid("b"));
    block_on(TenantCache::for_id(&store, &b).put("k", "B".into(), MINUTE)).unwrap();
    // Tenant a asks for a name shaped like b's full key.
    let b_gen = store.generation_of(&b).unwrap();
    let forged = format!("tenant:b:g{b_gen}:k");
    assert!(store.keys().contains(&forged));
    let got = block_on(TenantCache::for_id(&store, &a).get(&forged)).unwrap();
    assert_eq!(got, None);
    // A name cannot collide with the generation counter either.
    block_on(TenantCache::for_id(&store, &a).put("gen", "x".into(), MINUTE)).unwrap();
    assert_eq!(store.generation_of(&a).map(|g| g.len()), Some(32));
}

#[test]
fn empty_and_oversized_names_are_refused() {
    let store = Shared::default();
    let a = tid("acme");
    let cache = TenantCache::for_id(&store, &a);
    assert!(matches!(
        block_on(cache.get("")),
        Err(CacheError::InvalidKey)
    ));
    let long = "x".repeat(MAX_KEY_LEN + 1);
    assert!(matches!(
        block_on(cache.get(&long)),
        Err(CacheError::InvalidKey)
    ));
    assert!(store.keys().is_empty());
}

#[test]
fn ttl_is_capped_and_zero_removes() {
    let store = Shared::default();
    let a = tid("acme");
    let cache = TenantCache::for_id(&store, &a);
    block_on(cache.put("k", "v".into(), MAX_TTL * 100)).unwrap();
    assert_eq!(
        store.ttl(&format!(
            "tenant:acme:g{}:k",
            store.generation_of(&a).unwrap()
        )),
        MAX_TTL
    );
    let full = format!("tenant:acme:g{}:k", store.generation_of(&a).unwrap());
    assert!(store.is_stored(&full));
    block_on(cache.put("k", "v".into(), Duration::ZERO)).unwrap();
    assert!(!store.is_stored(&full), "zero TTL must remove the entry");
    assert_eq!(block_on(cache.get("k")).unwrap(), None);
}

#[test]
fn forget_and_zero_ttl_do_not_write_to_the_store() {
    let store = Shared::default();
    let a = tid("acme");
    let cache = TenantCache::for_id(&store, &a);
    assert!(!block_on(cache.forget("k")).unwrap());
    block_on(cache.put("k", "v".into(), Duration::ZERO)).unwrap();
    assert_eq!(store.stored_len(), 0);
    // A malformed generation is not replaced by them either.
    store.set(&generation_key(&a), "junk", GENERATION_TTL);
    assert!(!block_on(cache.forget("k")).unwrap());
    block_on(cache.put("k", "v".into(), Duration::ZERO)).unwrap();
    assert_eq!(store.stored_len(), 1);
    assert!(matches!(
        block_on(cache.forget("")),
        Err(CacheError::InvalidKey)
    ));
}

#[test]
fn forget_removes_a_live_value() {
    let store = Shared::default();
    let a = tid("acme");
    let cache = TenantCache::for_id(&store, &a);
    block_on(cache.put("k", "v".into(), MINUTE)).unwrap();
    assert!(block_on(cache.forget("k")).unwrap());
    assert_eq!(block_on(cache.get("k")).unwrap(), None);
}

#[test]
fn debug_shows_the_tenant_and_no_values() {
    let store = Shared::default();
    let a = tid("acme");
    block_on(TenantCache::for_id(&store, &a).put("k", "TOPSECRET".into(), MINUTE)).unwrap();
    let text = format!("{:?}", TenantCache::for_id(&store, &a));
    assert!(text.contains("acme"));
    assert!(!text.contains("TOPSECRET"));
}

#[test]
fn a_cache_built_from_a_scope_uses_that_tenants_namespace() {
    use crate::secret::Secret;
    use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantStatus};

    let tenant = Tenant {
        id: tid("acme"),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "db.internal".to_owned(),
            name: DatabaseName::new("tenant_acme").unwrap(),
            username: "u".to_owned(),
            password: Secret::new("p"),
            engine: None,
        },
    };
    let scope = TenantScope::for_tenant(&tenant).unwrap();
    let store = Shared::default();
    block_on(TenantCache::new(&store, &scope).put("k", "v".into(), MINUTE)).unwrap();
    let other = tid("globex");
    assert_eq!(
        block_on(TenantCache::for_id(&store, &other).get("k")).unwrap(),
        None
    );
    assert_eq!(
        block_on(TenantCache::for_id(&store, &tid("acme")).get("k")).unwrap(),
        Some("v".into())
    );
}
