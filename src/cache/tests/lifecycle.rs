//! Generation lifecycle: clear, lapse, add races and malformed values.

use super::*;

#[test]
fn clearing_twice_never_reuses_a_generation() {
    let store = Shared::default();
    let a = tid("acme");
    let cache = TenantCache::for_id(&store, &a);
    block_on(cache.put("k", "v".into(), MINUTE)).unwrap();
    let mut seen = vec![store.generation_of(&a).unwrap()];
    for _ in 0..3 {
        block_on(cache.clear()).unwrap();
        let next = store.generation_of(&a).unwrap();
        assert!(!seen.contains(&next));
        seen.push(next);
    }
}

#[test]
fn old_entries_stay_hidden_after_clear_and_after_the_generation_lapses() {
    let store = Shared::default();
    let a = tid("acme");
    let cache = TenantCache::for_id(&store, &a);
    let day = Duration::from_secs(24 * 60 * 60);

    // Clear case: the old entry is still physically live, yet unreadable.
    block_on(cache.put("c", "OLD-C".into(), MAX_TTL)).unwrap();
    let old_c = format!("tenant:acme:g{}:c", store.generation_of(&a).unwrap());
    block_on(cache.clear()).unwrap();
    assert!(
        store.keys().contains(&old_c),
        "old entry must still be live"
    );
    assert_eq!(block_on(cache.get("c")).unwrap(), None);

    // Lapse case: write an entry late in the generation's life so it outlives the generation.
    store.advance(day * 399);
    block_on(cache.put("k", "OLD".into(), MAX_TTL)).unwrap();
    let old_k = format!("tenant:acme:g{}:k", store.generation_of(&a).unwrap());
    store.advance(day * 2);
    assert_eq!(store.generation_of(&a), None, "generation must have lapsed");
    assert!(store.keys().contains(&old_k), "old entry must outlive it");
    assert_eq!(block_on(cache.get("k")).unwrap(), None);
    // A new generation exists now; the old entry stays hidden through a clear as well.
    block_on(cache.clear()).unwrap();
    assert_eq!(block_on(cache.get("k")).unwrap(), None);
    block_on(cache.put("k", "NEW".into(), MINUTE)).unwrap();
    assert_eq!(block_on(cache.get("k")).unwrap().as_deref(), Some("NEW"));
}

#[test]
fn losing_the_add_race_uses_the_winners_generation() {
    let store = Shared::default();
    let a = tid("acme");
    let winner = generation::fresh();
    let planted = winner.clone();
    let key = generation_key(&a);
    store.on_next_add_start(move |s| s.set(&key, &planted, GENERATION_TTL));

    let loser = TenantCache::for_id(&store, &a);
    block_on(loser.put("k", "from-loser".into(), MINUTE)).unwrap();

    assert_eq!(store.generation_of(&a).as_deref(), Some(winner.as_str()));
    let mut want = vec![generation_key(&a), format!("tenant:acme:g{winner}:k")];
    want.sort();
    assert_eq!(store.keys(), want);
    // Both callers see each other's writes.
    let other = TenantCache::for_id(&store, &a);
    assert_eq!(
        block_on(other.get("k")).unwrap().as_deref(),
        Some("from-loser")
    );
    block_on(other.put("j", "from-winner".into(), MINUTE)).unwrap();
    assert_eq!(
        block_on(loser.get("j")).unwrap().as_deref(),
        Some("from-winner")
    );
}

#[test]
fn losing_the_add_race_when_the_winner_vanishes_still_gets_a_usable_token() {
    let store = Shared::default();
    let a = tid("acme");
    let (start_key, end_key) = (generation_key(&a), generation_key(&a));
    let winner = generation::fresh();
    let planted = winner.clone();
    store.on_next_add_start(move |s| s.set(&start_key, &planted, GENERATION_TTL));
    store.on_next_add_end(move |s| s.evict(&end_key));

    let cache = TenantCache::for_id(&store, &a);
    block_on(cache.put("k", "v".into(), MINUTE)).unwrap();

    // The winner's token is gone; the loser used its own, never-used token.
    assert_eq!(store.generation_of(&a), None);
    let keys = store.keys();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].starts_with("tenant:acme:g"));
    assert!(!keys[0].contains(&winner));
    // Nothing is shared with the vanished generation, and the next call starts cleanly.
    assert_eq!(block_on(cache.get("k")).unwrap(), None);
}

#[test]
fn a_malformed_stored_generation_is_replaced() {
    let a = tid("acme");
    for bad in [
        "",
        "g0",
        "0",
        "ABCDEF0123456789ABCDEF0123456789",
        "has:colon",
    ] {
        let store = Shared::default();
        store.set(&generation_key(&a), bad, GENERATION_TTL);
        let cache = TenantCache::for_id(&store, &a);
        block_on(cache.put("k", "v".into(), MINUTE)).unwrap();
        let fresh = store.generation_of(&a).unwrap();
        assert_ne!(fresh, bad);
        assert!(generation::is_valid(&fresh), "{bad:?} was not replaced");
        assert_eq!(block_on(cache.get("k")).unwrap().as_deref(), Some("v"));
    }
}

#[test]
fn old_entries_do_not_return_after_the_generation_is_evicted_and_cleared() {
    let store = Shared::default();
    let a = tid("acme");
    let cache = TenantCache::for_id(&store, &a);
    block_on(cache.put("k", "OLD".into(), MAX_TTL)).unwrap();
    let before = store.generation_of(&a).unwrap();
    store.evict(&generation_key(&a));
    block_on(cache.clear()).unwrap();
    assert_ne!(store.generation_of(&a).unwrap(), before);
    assert_eq!(block_on(cache.get("k")).unwrap(), None);
    // Even a lapse after the clear does not resurrect it.
    store.evict(&generation_key(&a));
    assert_eq!(block_on(cache.get("k")).unwrap(), None);
    block_on(cache.put("k", "NEW".into(), MINUTE)).unwrap();
    assert_eq!(block_on(cache.get("k")).unwrap().as_deref(), Some("NEW"));
}
