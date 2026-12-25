//! What must hold on every backend, through the framework's own functions. `memory`, `sqlite` and
//! `live` run it.

use laravel::cache;
use laravel::rate_limit::{self, Limit};
use laravel::time::ToSpan as _;

use super::*;

/// Two tenant ids that no earlier run on the same server used.
pub(super) struct Tenants(pub(super) String, pub(super) String);

impl Tenants {
    pub(super) fn new(run: &str) -> Self {
        Self(format!("a-{run}"), format!("b-{run}"))
    }
}

/// Runs every check in the current application.
pub(super) async fn all(run: &str) {
    let tenants = Tenants::new(run);
    entries(&tenants).await;
    counters(&tenants).await;
    locks(&tenants).await;
    limits(&tenants).await;
    clearing(&tenants).await;
    first_use(&tenants).await;
    started_over(&tenants).await;
    names(&tenants).await;
}

async fn entries(Tenants(a, b): &Tenants) {
    at(Some(a), cache::put("e", "A", 1.minute())).await.unwrap();
    let get = || cache::get::<String>("e");
    assert_eq!(at(Some(b), get()).await.unwrap(), None);
    assert!(at(Some(b), cache::add("e", "B", 1.minute())).await.unwrap());
    assert!(!at(Some(b), cache::add("e", "X", 1.minute())).await.unwrap());
    assert_eq!(at(Some(a), get()).await.unwrap().as_deref(), Some("A"));
    assert_eq!(at(Some(b), get()).await.unwrap().as_deref(), Some("B"));

    let pairs = [("m1", 1), ("m2", 2)];
    at(Some(a), cache::put_many(pairs, 1.minute()))
        .await
        .unwrap();
    let many = || cache::many::<u8>(["m2", "none", "m1"]);
    assert_eq!(at(Some(a), many()).await.unwrap(), [Some(2), None, Some(1)]);
    assert_eq!(at(Some(b), many()).await.unwrap(), [None, None, None]);

    assert!(at(Some(a), cache::touch("e", 2.minutes())).await.unwrap());
    assert!(
        !at(Some(a), cache::touch("none", 2.minutes()))
            .await
            .unwrap()
    );
    assert!(at(Some(b), cache::forget("e")).await.unwrap());
    assert!(!at(Some(b), cache::forget("e")).await.unwrap());
    assert_eq!(at(Some(a), get()).await.unwrap().as_deref(), Some("A"));
}

async fn counters(Tenants(a, b): &Tenants) {
    let add = |by| cache::increment_or_add("n", by, 1.minute());
    assert_eq!(at(Some(a), add(5)).await.unwrap(), 5);
    assert_eq!(at(Some(a), add(5)).await.unwrap(), 10);
    assert_eq!(at(Some(b), cache::increment("n", 1)).await.unwrap(), None);
    assert_eq!(at(Some(b), add(1)).await.unwrap(), 1);
    assert_eq!(
        at(Some(a), cache::decrement("n", 1)).await.unwrap(),
        Some(9)
    );
    at(Some(a), cache::put("text", "x", 1.minute()))
        .await
        .unwrap();
    assert!(at(Some(a), cache::increment("text", 1)).await.is_err());
}

async fn locks(Tenants(a, b): &Tenants) {
    let lock = || cache::lock("job", 1.minute()).unwrap();
    let (of_a, of_b) = (at(Some(a), async { lock() }).await, lock());
    assert!(at(Some(a), of_a.acquire()).await.unwrap());
    assert!(
        at(Some(b), of_b.acquire()).await.unwrap(),
        "equal names do not meet"
    );
    assert!(!at(Some(a), lock().acquire()).await.unwrap());

    // The guard goes on in the tenant that took the lock, wherever it is used.
    for place in [Some(b.as_str()), None] {
        assert!(at(place, of_a.refresh()).await.unwrap());
        assert!(!at(place, of_a.acquire()).await.unwrap(), "held already");
    }
    assert!(at(Some(b), of_a.release()).await.unwrap());
    assert!(
        at(Some(b), of_b.is_owned()).await.unwrap(),
        "b's own lock is still held"
    );
    assert!(!at(Some(a), lock().is_locked()).await.unwrap());

    // Another process knows only the name and the owner, as a queue worker does.
    let restored = cache::restore_lock("job", of_b.owner()).unwrap();
    assert!(at(None, restored.release()).await.unwrap());
    assert!(!at(None, restored.release()).await.unwrap());
    assert!(!at(Some(b), lock().is_locked()).await.unwrap());

    let guarded = at(Some(a), async {
        lock()
            .get(|| async { at(Some(b), lock().is_locked()).await })
            .await
    });
    assert_eq!(guarded.await.unwrap(), Some(false));
    assert!(!at(Some(a), lock().is_locked()).await.unwrap());

    assert!(at(Some(a), of_a.acquire()).await.unwrap());
    at(Some(b), lock().force_release()).await.unwrap();
    assert!(at(Some(a), of_a.is_owned()).await.unwrap());
    at(Some(a), lock().force_release()).await.unwrap();
    assert!(!at(Some(a), lock().is_locked()).await.unwrap());
}

async fn limits(Tenants(a, b): &Tenants) {
    let attempt = || rate_limit::attempt("login", Limit::per_hour(2));
    for _ in 0..2 {
        assert!(at(Some(a), attempt()).await.unwrap().is_ok());
    }
    assert!(at(Some(a), attempt()).await.unwrap().is_err());
    assert_eq!(
        at(Some(b), attempt()).await.unwrap().unwrap().remaining(),
        1
    );
    at(Some(b), rate_limit::clear("login")).await.unwrap();
    assert!(
        at(Some(a), attempt()).await.unwrap().is_err(),
        "b cleared only its own"
    );
}

async fn clearing(Tenants(a, b): &Tenants) {
    let get = || cache::get::<String>("c");
    let central = || cache::store("central").unwrap();
    at(Some(a), cache::put("c", "A", 1.minute())).await.unwrap();
    at(Some(b), cache::put("c", "B", 1.minute())).await.unwrap();
    central().put("c", "C", 1.minute()).await.unwrap();
    let held = at(Some(a), async { cache::lock("c", 1.minute()).unwrap() }).await;
    assert!(at(Some(a), held.acquire()).await.unwrap());

    at(Some(a), cache::flush()).await.unwrap();
    assert_eq!(at(Some(a), get()).await.unwrap(), None);
    assert_eq!(at(Some(b), get()).await.unwrap().as_deref(), Some("B"));
    assert_eq!(
        central().get::<String>("c").await.unwrap().as_deref(),
        Some("C")
    );
    assert!(
        at(None, held.release()).await.unwrap(),
        "a clear leaves locks held"
    );

    assert!(
        at(None, cache::flush()).await.is_err(),
        "nothing to clear outside a tenant"
    );
    central().flush().await.unwrap();
    assert_eq!(central().get::<String>("c").await.unwrap(), None);
    assert_eq!(at(Some(b), get()).await.unwrap().as_deref(), Some("B"));
}

/// `a` was dropped and is created again: nothing of the old one is left, and nobody else notices.
async fn started_over(Tenants(a, b): &Tenants) {
    let get = || cache::get::<String>("s");
    let lock = || cache::lock("s", 1.minute()).unwrap();
    let long = "s".repeat(400); // its lock is kept under a hash
    let long_lock = || cache::lock(&long, 1.minute()).unwrap();
    // Ids that a careless pattern or prefix would take for `a`.
    let near = [format!("{a}x"), format!("{a}-1"), b.clone()];
    for id in near.iter().chain([a]) {
        at(Some(id), cache::put("s", id, 1.minute())).await.unwrap();
        assert!(at(Some(id), lock().acquire()).await.unwrap());
        assert!(at(Some(id), long_lock().acquire()).await.unwrap());
    }
    let central = || cache::store("central").unwrap();
    central().put("s", "C", 1.minute()).await.unwrap();

    super::start_over::start_over(&TenantId::new(a.as_str()).unwrap())
        .await
        .unwrap();
    assert_eq!(at(Some(a), get()).await.unwrap(), None);
    assert!(at(Some(a), lock().acquire()).await.unwrap(), "a lock stays");
    assert!(at(Some(a), long_lock().acquire()).await.unwrap());
    for id in &near {
        assert_eq!(at(Some(id), get()).await.unwrap().as_ref(), Some(id));
        assert!(at(Some(id), lock().is_locked()).await.unwrap());
        assert!(at(Some(id), long_lock().is_locked()).await.unwrap());
    }
    assert_eq!(
        central().get::<String>("s").await.unwrap().as_deref(),
        Some("C")
    );
}

/// Twenty callers meet a tenant that has no generation yet. All must agree on one.
async fn first_use(Tenants(a, _): &Tenants) {
    let fresh = format!("{a}-new");
    let adds = (0..20).map(|n| at(Some(&fresh), cache::add("first", n, 1.minute())));
    let added = futures_util::future::join_all(adds).await;
    let won: Vec<_> = added
        .iter()
        .filter(|added| *added.as_ref().unwrap())
        .collect();
    assert_eq!(won.len(), 1, "{added:?}");
}

/// Names that a database could confuse with each other, and one that is too long for it.
async fn names(Tenants(a, _): &Tenants) {
    let long = "x".repeat(400);
    let all = ["key", "KEY", "key ", "k\u{e9}y", "", ":", &long];
    for name in all {
        let put = cache::put(name, name, 1.minute());
        at(Some(a), put).await.unwrap();
    }
    for name in all {
        let found = at(Some(a), cache::get::<String>(name)).await.unwrap();
        assert_eq!(found.as_deref(), Some(name));
    }
}
