use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread;
use std::time::Duration;

use super::*;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantDatabase, TenantStatus};

struct ThreadWaker(thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Minimal executor: the crate has no async runtime dependency.
fn block_on<T>(fut: impl Future<Output = T>) -> T {
    let mut fut = pin!(fut);
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        thread::park();
    }
}

fn tenant(id: &str, status: TenantStatus) -> Tenant {
    Tenant {
        id: TenantId::new(id).unwrap(),
        status,
        database: TenantDatabase {
            host: "127.0.0.1".into(),
            name: DatabaseName::new("tenant_db").unwrap(),
            username: "app".into(),
            password: Secret::new("pw"),
            engine: None,
        },
    }
}

/// A fake central database: host to (tenant id, status), plus a call counter.
#[derive(Clone, Default)]
struct FakeDb {
    rows: Arc<Mutex<Vec<(String, String, TenantStatus)>>>,
    calls: Arc<AtomicUsize>,
    fast: bool,
}

impl FakeDb {
    fn with(rows: &[(&str, &str)]) -> Self {
        let db = Self::default();
        for (host, id) in rows {
            db.rows
                .lock()
                .unwrap()
                .push((host.to_string(), id.to_string(), TenantStatus::Active));
        }
        db
    }

    fn set_status(&self, id: &str, status: TenantStatus) {
        for row in self.rows.lock().unwrap().iter_mut() {
            if row.1 == id {
                row.2 = status;
            }
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    async fn load(&self, host: Domain) -> Result<Option<Tenant>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Slow enough that concurrent callers overlap.
        if !self.fast {
            thread::sleep(Duration::from_millis(30));
        }
        let rows = self.rows.lock().unwrap();
        Ok(rows
            .iter()
            .find(|r| r.0 == host.as_str())
            .map(|r| tenant(&r.1, r.2)))
    }
}

fn lookup(
    reg: &TenantRegistry,
    db: &FakeDb,
    host: &str,
) -> Result<Arc<Tenant>, RegistryError<String>> {
    block_on(reg.lookup(host, |d| {
        let db = db.clone();
        async move { db.load(d).await }
    }))
}

fn long() -> Duration {
    Duration::from_secs(60)
}

fn config(max: u64, ttl: Duration, neg_ttl: Duration) -> RegistryConfig {
    RegistryConfig {
        max_entries: max,
        ttl,
        negative_max_entries: max,
        negative_ttl: neg_ttl,
    }
}

#[test]
fn warm_host_costs_one_loader_call() {
    let db = FakeDb::with(&[("a.example.com", "a")]);
    let reg = TenantRegistry::new(config(100, long(), long()));
    for host in ["a.example.com", "A.Example.com:8080", "a.example.com."] {
        assert_eq!(lookup(&reg, &db, host).unwrap().id.as_str(), "a");
    }
    assert_eq!(db.calls(), 1);
}

/// Dropping a refused record keeps what was read after it, and every other tenant.
#[cfg(feature = "laravel")]
#[test]
fn forget_read_drops_only_records_of_the_tenant_read_no_later() {
    let hosts = ["a1.test", "a2.test", "a3.test", "b.test"];
    let mut db = FakeDb::with(&[
        (hosts[0], "a"),
        (hosts[1], "a"),
        (hosts[2], "a"),
        (hosts[3], "b"),
    ]);
    db.fast = true;
    let reg = TenantRegistry::new(config(100, long(), long()));
    let find = |host: &str| {
        block_on(reg.lookup_context(host, |d| {
            let db = db.clone();
            async move { db.load(d).await }
        }))
        .unwrap()
    };
    // Read in this order: b, a1, a2, a3.
    find(hosts[3]);
    let contexts = [hosts[0], hosts[1], hosts[2]].map(find);
    assert_eq!(db.calls(), 4);
    reg.forget_read(&contexts[1]);
    for (host, calls) in [(hosts[3], 4), (hosts[2], 4), (hosts[0], 5), (hosts[1], 6)] {
        find(host);
        assert_eq!(db.calls(), calls, "{host}");
    }
}

#[test]
fn unknown_host_is_negative_cached_with_its_own_ttl() {
    // Fast loader: the three lookups take microseconds, far inside the 400 ms negative TTL;
    // the 900 ms sleep is far beyond it.
    let mut db = FakeDb::with(&[]);
    db.fast = true;
    let reg = TenantRegistry::new(config(100, long(), Duration::from_millis(400)));
    for _ in 0..3 {
        assert!(matches!(
            lookup(&reg, &db, "nope.example.com"),
            Err(RegistryError::NotFound)
        ));
    }
    assert_eq!(db.calls(), 1);
    thread::sleep(Duration::from_millis(900));
    assert!(matches!(
        lookup(&reg, &db, "nope.example.com"),
        Err(RegistryError::NotFound)
    ));
    assert_eq!(db.calls(), 2);
}

#[test]
fn positive_entries_expire_after_ttl() {
    let db = FakeDb::with(&[("a.example.com", "a")]);
    let reg = TenantRegistry::new(config(100, Duration::from_millis(150), long()));
    lookup(&reg, &db, "a.example.com").unwrap();
    thread::sleep(Duration::from_millis(250));
    lookup(&reg, &db, "a.example.com").unwrap();
    assert_eq!(db.calls(), 2);
}

#[test]
fn concurrent_misses_run_one_loader_call() {
    const THREADS: usize = 16;
    let db = FakeDb::with(&[("a.example.com", "a")]);
    let reg = TenantRegistry::new(config(100, long(), long()));
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|_| {
            let (reg, db, barrier) = (reg.clone(), db.clone(), Arc::clone(&barrier));
            thread::spawn(move || {
                barrier.wait();
                lookup(&reg, &db, "a.example.com").map(|t| t.id.clone())
            })
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().unwrap().unwrap().as_str(), "a");
    }
    assert_eq!(db.calls(), 1);
}

#[test]
fn concurrent_misses_for_unknown_host_run_one_loader_call() {
    const THREADS: usize = 16;
    let db = FakeDb::with(&[]);
    let reg = TenantRegistry::new(config(100, long(), long()));
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|_| {
            let (reg, db, barrier) = (reg.clone(), db.clone(), Arc::clone(&barrier));
            thread::spawn(move || {
                barrier.wait();
                lookup(&reg, &db, "nope.example.com")
            })
        })
        .collect();
    for h in handles {
        let r = h.join().unwrap();
        assert!(matches!(r, Err(RegistryError::NotFound)), "{r:?}");
    }
    assert_eq!(db.calls(), 1);
}

#[test]
fn cache_size_stays_bounded() {
    let rows: Vec<(String, String)> = (0..300)
        .map(|i| (format!("h{i}.example.com"), format!("t{i}")))
        .collect();
    let refs: Vec<(&str, &str)> = rows.iter().map(|(h, i)| (h.as_str(), i.as_str())).collect();
    let mut db = FakeDb::with(&refs);
    db.fast = true;
    let reg = TenantRegistry::new(config(10, long(), long()));
    for (host, _) in &rows {
        lookup(&reg, &db, host).unwrap();
    }
    for i in 0..300 {
        let _ = lookup(&reg, &db, &format!("unknown{i}.example.com"));
    }
    block_on(reg.run_pending_tasks());
    let (positive, negative) = (reg.entry_count(), reg.negative_entry_count());
    assert!(positive > 0 && positive <= 10, "positive: {positive}");
    assert!(negative > 0 && negative <= 10, "negative: {negative}");
}

#[test]
fn invalidate_tenant_drops_every_host_and_refuses_suspended() {
    let db = FakeDb::with(&[
        ("a.example.com", "a"),
        ("www.a.example.com", "a"),
        ("b.example.com", "b"),
    ]);
    let reg = TenantRegistry::new(config(100, long(), long()));
    for h in ["a.example.com", "www.a.example.com", "b.example.com"] {
        lookup(&reg, &db, h).unwrap();
    }
    assert_eq!(db.calls(), 3);

    db.set_status("a", TenantStatus::Suspended);
    // Still cached until invalidated.
    assert!(lookup(&reg, &db, "a.example.com").is_ok());

    reg.invalidate_tenant(&TenantId::new("a").unwrap());
    for h in ["a.example.com", "www.a.example.com"] {
        assert!(matches!(
            lookup(&reg, &db, h),
            Err(RegistryError::NotServable(TenantStatus::Suspended))
        ));
    }
    assert_eq!(db.calls(), 5, "both hosts of tenant a reloaded");
    // Tenant b was not touched.
    lookup(&reg, &db, "b.example.com").unwrap();
    assert_eq!(db.calls(), 5);
}

type Lookup = Result<Arc<Tenant>, RegistryError<String>>;

/// Starts a lookup of `host` on another thread whose loader reads the row, reports that it
/// has read it, then waits for the returned sender before it returns the (now old) row.
fn parked_lookup(
    reg: &TenantRegistry,
    db: &FakeDb,
    host: &'static str,
) -> (thread::JoinHandle<Lookup>, mpsc::Sender<()>) {
    let (read_tx, read_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let (reg, db) = (reg.clone(), db.clone());
    let handle = thread::spawn(move || {
        block_on(reg.lookup(host, move |d| async move {
            let row = db.load(d).await;
            read_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            row
        }))
    });
    read_rx.recv().unwrap();
    (handle, release_tx)
}

#[test]
fn load_running_during_invalidate_tenant_is_not_cached() {
    let mut db = FakeDb::with(&[("a.example.com", "a")]);
    db.fast = true;
    let reg = TenantRegistry::new(config(100, long(), long()));

    // The loader has read the tenant as active and is parked.
    let (parked, release) = parked_lookup(&reg, &db, "a.example.com");
    db.set_status("a", TenantStatus::Suspended);
    reg.invalidate_tenant(&TenantId::new("a").unwrap());
    release.send(()).unwrap();

    // The overlapping lookup may return what it read, but must not cache it.
    assert_eq!(parked.join().unwrap().unwrap().status, TenantStatus::Active);
    assert_eq!(db.calls(), 1);
    assert!(matches!(
        lookup(&reg, &db, "a.example.com"),
        Err(RegistryError::NotServable(TenantStatus::Suspended))
    ));
    assert_eq!(db.calls(), 2, "the next lookup called the loader again");
    // The reloaded (suspended) tenant is cached and still refused.
    assert!(matches!(
        lookup(&reg, &db, "a.example.com"),
        Err(RegistryError::NotServable(TenantStatus::Suspended))
    ));
    assert_eq!(db.calls(), 2);
}

#[test]
fn lookup_started_after_invalidate_never_gets_the_older_load() {
    let mut db = FakeDb::with(&[("a.example.com", "a")]);
    db.fast = true;
    let reg = TenantRegistry::new(config(100, long(), long()));

    let (parked, release) = parked_lookup(&reg, &db, "a.example.com");
    db.set_status("a", TenantStatus::Suspended);
    reg.invalidate_tenant(&TenantId::new("a").unwrap());
    // Started after the invalidation; most likely joins the parked load as a waiter.
    let late = {
        let (reg, db) = (reg.clone(), db.clone());
        thread::spawn(move || lookup(&reg, &db, "a.example.com"))
    };
    thread::sleep(Duration::from_millis(100));
    release.send(()).unwrap();

    assert!(parked.join().unwrap().is_ok());
    let r = late.join().unwrap();
    assert!(
        matches!(r, Err(RegistryError::NotServable(TenantStatus::Suspended))),
        "{r:?}"
    );
    assert_eq!(db.calls(), 2);
}

#[test]
fn unknown_host_load_running_during_forget_host_is_not_cached() {
    let mut db = FakeDb::with(&[]);
    db.fast = true;
    let reg = TenantRegistry::new(config(100, long(), long()));

    // The loader has seen no row for the host and is parked.
    let (parked, release) = parked_lookup(&reg, &db, "new.example.com");
    db.rows
        .lock()
        .unwrap()
        .push(("new.example.com".into(), "n".into(), TenantStatus::Active));
    block_on(reg.forget_host("new.example.com"));
    release.send(()).unwrap();

    assert!(matches!(
        parked.join().unwrap(),
        Err(RegistryError::NotFound)
    ));
    block_on(reg.run_pending_tasks());
    assert_eq!(reg.negative_entry_count(), 0);
    assert_eq!(
        lookup(&reg, &db, "new.example.com").unwrap().id.as_str(),
        "n"
    );
    assert_eq!(db.calls(), 2);
}

#[test]
fn cached_non_servable_tenant_is_refused() {
    let db = FakeDb::with(&[("a.example.com", "a")]);
    db.set_status("a", TenantStatus::Blocked);
    let reg = TenantRegistry::new(config(100, long(), long()));
    for _ in 0..2 {
        assert!(matches!(
            lookup(&reg, &db, "a.example.com"),
            Err(RegistryError::NotServable(TenantStatus::Blocked))
        ));
    }
    assert_eq!(db.calls(), 1);
}

#[test]
fn forget_host_clears_negative_entry() {
    let db = FakeDb::with(&[]);
    let reg = TenantRegistry::new(config(100, long(), long()));
    assert!(lookup(&reg, &db, "new.example.com").is_err());
    db.rows
        .lock()
        .unwrap()
        .push(("new.example.com".into(), "n".into(), TenantStatus::Active));
    assert!(lookup(&reg, &db, "new.example.com").is_err());
    block_on(reg.forget_host("new.example.com"));
    assert!(lookup(&reg, &db, "new.example.com").is_ok());
}

#[test]
fn loader_errors_are_not_cached_and_invalid_hosts_skip_the_loader() {
    let reg = TenantRegistry::new(config(100, long(), long()));
    let calls = AtomicUsize::new(0);
    for _ in 0..2 {
        let r = block_on(reg.lookup("a.example.com", |_| async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err::<Option<Tenant>, _>("db down".to_string())
        }));
        match r {
            Err(RegistryError::Loader(e)) => assert_eq!(e.inner(), "db down"),
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let r = block_on(reg.lookup("bad host!", |_| async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok::<Option<Tenant>, String>(None)
    }));
    assert!(matches!(r, Err(RegistryError::InvalidHost(_))));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn debug_output_hides_the_password() {
    let db = FakeDb::with(&[("a.example.com", "a")]);
    let reg = TenantRegistry::new(config(100, long(), long()));
    let t = lookup(&reg, &db, "a.example.com").unwrap();
    assert!(!format!("{t:?} {reg:?}").contains("pw\""));
}
