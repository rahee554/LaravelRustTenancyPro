//! The budget never hands a pool registered for one database engine to a caller of another.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::tests::{RecordingSink, id, tenant};
use super::*;
use crate::tenant::Tenant;

/// A sink that registers for a chosen engine and records what it did.
struct EngineSink {
    engine: ConnectionEngine,
    events: Mutex<Vec<String>>,
}

impl EngineSink {
    fn new(engine: ConnectionEngine) -> Self {
        Self {
            engine,
            events: Mutex::default(),
        }
    }
}

impl ConnectionSink for EngineSink {
    fn register(&self, name: &str, _tenant: &Tenant, _max: u32) {
        self.events.lock().unwrap().push(format!("+{name}"));
    }
    fn unregister(&self, name: &str) {
        self.events.lock().unwrap().push(format!("-{name}"));
    }
    fn engine(&self) -> ConnectionEngine {
        self.engine
    }
}

#[test]
fn a_sink_defaults_to_mysql() {
    assert_eq!(RecordingSink::default().engine(), ConnectionEngine::MySql);
    assert_eq!(ConnectionEngine::default(), ConnectionEngine::MySql);
}

#[test]
fn a_pool_of_another_engine_is_refused_leased_or_idle() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let mysql = RecordingSink::default();
    let sqlite = EngineSink::new(ConnectionEngine::Sqlite);

    let lease = budget.acquire(&tenant("a"), &mysql).unwrap();
    // Leased: refused, and the MySQL pool is neither replaced nor unregistered.
    assert_eq!(
        budget.acquire(&tenant("a"), &sqlite).unwrap_err(),
        PoolError::EngineMismatch
    );
    drop(lease);
    // Idle: still refused. Unlike a settings change, an engine mismatch is never "fixed" by
    // re-registering, so neither side silently takes over the other's connection.
    assert_eq!(
        budget.acquire(&tenant("a"), &sqlite).unwrap_err(),
        PoolError::EngineMismatch
    );
    assert!(
        sqlite.events.lock().unwrap().is_empty(),
        "nothing registered"
    );
    assert!(mysql.has("tenant:a"));
    assert_eq!(*mysql.events.lock().unwrap(), vec!["+tenant:a"]);
    assert_eq!(budget.leases(&id("a")), 0);

    // The same engine keeps reusing its pool.
    drop(budget.acquire(&tenant("a"), &mysql).unwrap());
    assert_eq!(*mysql.events.lock().unwrap(), vec!["+tenant:a"]);
}

#[test]
fn mysql_and_mariadb_never_share_a_pool() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let mysql = EngineSink::new(ConnectionEngine::MySql);
    let mariadb = EngineSink::new(ConnectionEngine::MariaDb);
    for (name, first, other) in [("m", &mysql, &mariadb), ("n", &mariadb, &mysql)] {
        drop(budget.acquire(&tenant(name), first).unwrap());
        let refused = budget.acquire(&tenant(name), other).unwrap_err();
        assert_eq!(refused, PoolError::EngineMismatch);
    }
}

#[test]
fn the_other_engine_registers_after_an_explicit_eviction() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let postgres = EngineSink::new(ConnectionEngine::Postgres);
    let sqlite = EngineSink::new(ConnectionEngine::Sqlite);

    drop(budget.acquire(&tenant("b"), &postgres).unwrap());
    assert_eq!(
        budget.acquire(&tenant("b"), &sqlite).unwrap_err(),
        PoolError::EngineMismatch
    );
    assert!(budget.evict(&id("b"), &postgres));
    drop(budget.acquire(&tenant("b"), &sqlite).unwrap());
    assert_eq!(*sqlite.events.lock().unwrap(), vec!["+tenant:b"]);
}

#[test]
fn the_mismatch_is_a_fixed_500_without_tenant_data() {
    // The variant carries no field, so its text and debug form are constants: pin them exactly.
    let err = crate::middleware::RoutingError::Pool(PoolError::EngineMismatch);
    assert_eq!(err.status(), 500);
    assert_eq!(
        err.to_string(),
        "this tenant's open connection was registered for another database engine"
    );
    assert_eq!(format!("{err:?}"), "Pool(EngineMismatch)");
    // A real mismatch of a real tenant yields that same constant, whatever the tenant or engine.
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    drop(
        budget
            .acquire(&tenant("acme-secret"), &RecordingSink::default())
            .unwrap(),
    );
    let refused = budget
        .acquire(
            &tenant("acme-secret"),
            &EngineSink::new(ConnectionEngine::Sqlite),
        )
        .unwrap_err();
    assert_eq!(refused, PoolError::EngineMismatch);
    assert_eq!(refused.to_string(), PoolError::EngineMismatch.to_string());
}

/// A sink of a SQLite engine in `directory` (re-review L1).
struct DirSink {
    directory: PathBuf,
    events: Mutex<Vec<String>>,
}

impl DirSink {
    fn new(directory: &str) -> Self {
        Self {
            directory: PathBuf::from(directory),
            events: Mutex::default(),
        }
    }
}

impl ConnectionSink for DirSink {
    fn register(&self, name: &str, _tenant: &Tenant, _max: u32) {
        self.events.lock().unwrap().push(format!("+{name}"));
    }
    fn unregister(&self, name: &str) {
        self.events.lock().unwrap().push(format!("-{name}"));
    }
    fn engine(&self) -> ConnectionEngine {
        ConnectionEngine::Sqlite
    }
    fn directory(&self) -> Option<&Path> {
        Some(&self.directory)
    }
}

#[test]
fn two_sqlite_directories_never_share_a_pool() {
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let one = DirSink::new("/tenants/one");
    let two = DirSink::new("/tenants/two");

    let lease = budget.acquire(&tenant("c"), &one).unwrap();
    assert_eq!(
        budget.acquire(&tenant("c"), &two).unwrap_err(),
        PoolError::EngineMismatch,
        "leased"
    );
    drop(lease);
    assert_eq!(
        budget.acquire(&tenant("c"), &two).unwrap_err(),
        PoolError::EngineMismatch,
        "idle: never re-registered in the other directory"
    );
    // A SQLite sink that names no directory is not the same pool either.
    assert_eq!(
        budget
            .acquire(&tenant("c"), &EngineSink::new(ConnectionEngine::Sqlite))
            .unwrap_err(),
        PoolError::EngineMismatch
    );
    assert!(two.events.lock().unwrap().is_empty(), "nothing registered");
    assert_eq!(*one.events.lock().unwrap(), vec!["+tenant:c"]);

    // The same directory keeps reusing its pool; after an explicit eviction the other may open.
    drop(
        budget
            .acquire(&tenant("c"), &DirSink::new("/tenants/one"))
            .unwrap(),
    );
    assert_eq!(*one.events.lock().unwrap(), vec!["+tenant:c"]);
    assert!(budget.evict(&id("c"), &one));
    drop(budget.acquire(&tenant("c"), &two).unwrap());
    assert_eq!(*two.events.lock().unwrap(), vec!["+tenant:c"]);
}
