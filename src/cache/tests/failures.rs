//! Fail-closed behaviour, malformed generations and tenant-id prefix collisions.

use super::fake::Op;
use super::*;

fn gen_key(t: &str) -> String {
    generation_key(&tid(t))
}

fn only_generation_reads(store: &Shared, t: &str) {
    for (op, key) in store.calls() {
        assert_eq!(op, Op::Get, "a write happened after the failed read: {key}");
        assert_eq!(key, gen_key(t), "an unscoped or data key was read: {key}");
    }
}

#[test]
fn a_failed_generation_read_stops_every_operation_before_any_other_call() {
    let a = tid("acme");
    for run in 0..4 {
        let store = Shared::default();
        store.fail_on(Op::Get, ":gen");
        let cache = TenantCache::for_id(&store, &a);
        let result = match run {
            0 => block_on(cache.get("k")).map(drop),
            1 => block_on(cache.put("k", "v".into(), MINUTE)),
            2 => block_on(cache.forget("k")).map(drop),
            _ => block_on(cache.put("k", "v".into(), Duration::ZERO)),
        };
        let err = result.unwrap_err();
        assert!(matches!(err, CacheError::Backend(_)));
        assert!(err.to_string().contains("boom"));
        only_generation_reads(&store, "acme");
        assert_eq!(store.stored_len(), 0);
    }
}

#[test]
fn a_failed_read_does_not_fall_back_to_the_unscoped_key() {
    let store = Shared::failing();
    let a = tid("acme");
    store.set("k", "CENTRAL", MINUTE);
    let err = block_on(TenantCache::for_id(&store, &a).get("k")).unwrap_err();
    assert!(matches!(err, CacheError::Backend(_)));
    only_generation_reads(&store, "acme");
}

#[test]
fn put_add_forget_and_clear_errors_are_returned_not_swallowed() {
    let a = tid("acme");

    // add fails: the first use of a tenant creates its generation with add.
    let store = Shared::default();
    store.fail_on(Op::Add, ":gen");
    let err = block_on(TenantCache::for_id(&store, &a).put("k", "v".into(), MINUTE));
    assert!(matches!(err, Err(CacheError::Backend(_))));

    // put of the data key fails.
    let store = Shared::default();
    store.fail_on(Op::Put, ":k");
    let err = block_on(TenantCache::for_id(&store, &a).put("k", "v".into(), MINUTE));
    assert!(matches!(err, Err(CacheError::Backend(_))));

    // put that repairs a malformed generation fails.
    let store = Shared::default();
    store.set(&gen_key("acme"), "junk", GENERATION_TTL);
    store.fail_on(Op::Put, ":gen");
    let err = block_on(TenantCache::for_id(&store, &a).get("k"));
    assert!(matches!(err, Err(CacheError::Backend(_))));

    // forget of the data key fails.
    let store = Shared::default();
    block_on(TenantCache::for_id(&store, &a).put("k", "v".into(), MINUTE)).unwrap();
    store.fail_on(Op::Forget, ":k");
    let err = block_on(TenantCache::for_id(&store, &a).forget("k"));
    assert!(matches!(err, Err(CacheError::Backend(_))));
    // A zero-TTL put is a forget and reports the same failure.
    let err = block_on(TenantCache::for_id(&store, &a).put("k", "v".into(), Duration::ZERO));
    assert!(matches!(err, Err(CacheError::Backend(_))));

    // clear fails, and the old generation stays as it was.
    let store = Shared::default();
    block_on(TenantCache::for_id(&store, &a).put("k", "v".into(), MINUTE)).unwrap();
    let before = store.generation_of(&a);
    store.fail_on(Op::Put, ":gen");
    let err = block_on(TenantCache::for_id(&store, &a).clear());
    assert!(matches!(err, Err(CacheError::Backend(_))));
    assert_eq!(store.generation_of(&a), before);
}

#[test]
fn a_non_string_stored_generation_is_replaced_not_fatal() {
    let a = tid("acme");
    for raw in ["5", "{\"n\":1}"] {
        let store = Shared::default();
        store.set_raw(&gen_key("acme"), raw, GENERATION_TTL);
        let cache = TenantCache::for_id(&store, &a);
        block_on(cache.put("k", "v".into(), MINUTE)).unwrap();
        let fresh = store.generation_of(&a).unwrap();
        assert!(generation::is_valid(&fresh), "{raw} was not replaced");
        assert_eq!(block_on(cache.get("k")).unwrap().as_deref(), Some("v"));
        assert!(block_on(cache.forget("k")).unwrap());
    }
}

#[test]
fn forget_ignores_a_malformed_generation_and_leaves_the_key_it_would_build() {
    let store = Shared::default();
    let a = tid("a");
    store.set(&gen_key("a"), "x:tenant:b", GENERATION_TTL);
    let trap = namespaced_key(&a, "x:tenant:b", "k");
    store.set(&trap, "KEEP", MINUTE);
    assert!(!block_on(TenantCache::for_id(&store, &a).forget("k")).unwrap());
    assert!(store.keys().contains(&trap), "forget touched the trap key");
    assert_eq!(store.generation_of(&a).as_deref(), Some("x:tenant:b"));
}

#[test]
fn tenant_ids_that_are_prefixes_of_each_other_do_not_collide() {
    for (short, long) in [("a", "ab"), ("a", "a-b")] {
        let store = Shared::default();
        let (s, l) = (tid(short), tid(long));
        block_on(TenantCache::for_id(&store, &s).put("k", "SHORT".into(), MINUTE)).unwrap();
        block_on(TenantCache::for_id(&store, &l).put("k", "LONG".into(), MINUTE)).unwrap();
        let got = |t: &TenantId| block_on(TenantCache::for_id(&store, t).get("k")).unwrap();
        assert_eq!(got(&s).as_deref(), Some("SHORT"));
        assert_eq!(got(&l).as_deref(), Some("LONG"));
        block_on(TenantCache::for_id(&store, &s).clear()).unwrap();
        assert_eq!(got(&s), None);
        assert_eq!(got(&l).as_deref(), Some("LONG"));
    }
}
