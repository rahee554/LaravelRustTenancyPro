//! Concurrency and pool-limit stress tests (spec section 19).
//!
//! The in-process test runs against the real `PoolBudget` with a counting sink and measures the
//! peak open pools and peak registered connections. It does not touch a database. The
//! cross-tenant rows check needs a live MySQL server and is `#[ignore]`d.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use laravel_rust_tenancy_pro::pool::{ConnectionSink, PoolBudget, PoolError, PoolLimits};
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
};

fn tenant(i: usize) -> Tenant {
    Tenant {
        id: TenantId::new(format!("t{i}")).unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "127.0.0.1".into(),
            name: DatabaseName::new(format!("tenant_t{i}")).unwrap(),
            username: "app".into(),
            password: Secret::new("stress-test-password"),
            engine: None,
        },
    }
}

/// Counts registered pools and the connections they may open; records the peaks.
#[derive(Default)]
struct CountingSink {
    open: Mutex<HashSet<String>>,
    connections: AtomicU64,
    peak_pools: AtomicU64,
    peak_connections: AtomicU64,
    violations: AtomicU64,
}

impl ConnectionSink for CountingSink {
    fn register(&self, name: &str, _tenant: &Tenant, max: u32) {
        let mut open = self.open.lock().unwrap();
        if !open.insert(name.to_owned()) {
            self.violations.fetch_add(1, Ordering::SeqCst);
        }
        let conns = self.connections.fetch_add(u64::from(max), Ordering::SeqCst) + u64::from(max);
        self.peak_pools
            .fetch_max(open.len() as u64, Ordering::SeqCst);
        self.peak_connections.fetch_max(conns, Ordering::SeqCst);
    }
    fn unregister(&self, name: &str) {
        if !self.open.lock().unwrap().remove(name) {
            self.violations.fetch_add(1, Ordering::SeqCst);
        }
        // Every pool registers with the same per-pool maximum, taken from the limits below.
        self.connections.fetch_sub(PER_POOL, Ordering::SeqCst);
    }
}

const PER_POOL: u64 = 5;
const MAX_TOTAL: u32 = 50;
const MAX_POOLS: u32 = 100;
const ROUNDS: usize = 200;

fn stress(tenants: usize, threads: usize) {
    let limits = PoolLimits::new(PER_POOL as u32, MAX_TOTAL, MAX_POOLS).unwrap();
    let budget = PoolBudget::new(limits);
    let sink = Arc::new(CountingSink::default());
    let all: Arc<Vec<Tenant>> = Arc::new((0..tenants).map(tenant).collect());
    let barrier = Arc::new(Barrier::new(threads));
    let (granted, refused) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let misrouted = Arc::new(AtomicU64::new(0));

    let handles: Vec<_> = (0..threads)
        .map(|n| {
            let (budget, sink, all, barrier) = (
                budget.clone(),
                Arc::clone(&sink),
                Arc::clone(&all),
                Arc::clone(&barrier),
            );
            let (granted, refused, misrouted) = (
                Arc::clone(&granted),
                Arc::clone(&refused),
                Arc::clone(&misrouted),
            );
            thread::spawn(move || {
                let mut seed = 0x9E37_79B9_7F4A_7C15_u64 ^ (n as u64 + 1);
                barrier.wait();
                for _ in 0..ROUNDS {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    let t = &all[(seed % all.len() as u64) as usize];
                    match budget.acquire(t, &*sink) {
                        Ok(lease) => {
                            granted.fetch_add(1, Ordering::SeqCst);
                            // The lease must name this tenant's own connection and no other.
                            if lease.connection_name() != format!("tenant:{}", t.id.as_str())
                                || lease.tenant() != &t.id
                            {
                                misrouted.fetch_add(1, Ordering::SeqCst);
                            }
                            thread::yield_now();
                        }
                        Err(PoolError::Exhausted { .. }) => {
                            refused.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(PoolError::SettingsChanged | PoolError::EngineMismatch) => {
                            sink.violations.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(other) => panic!("unexpected refusal: {other}"),
                    }
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }

    let peak_pools = sink.peak_pools.load(Ordering::SeqCst);
    let peak_conns = sink.peak_connections.load(Ordering::SeqCst);
    let stats = budget.stats();
    println!(
        "MEASURED tenants={tenants} threads={threads} acquires={} granted={} refused={} \
         peak_open_pools={peak_pools} (limit {}) peak_registered_connections={peak_conns} \
         (limit TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS={MAX_TOTAL}) final_open_pools={} final_leases={}",
        threads * ROUNDS,
        granted.load(Ordering::SeqCst),
        refused.load(Ordering::SeqCst),
        limits.pool_capacity(),
        stats.open_pools,
        stats.leases,
    );

    assert_eq!(sink.violations.load(Ordering::SeqCst), 0);
    assert_eq!(
        misrouted.load(Ordering::SeqCst),
        0,
        "a lease named another tenant's connection"
    );
    assert!(peak_pools <= u64::from(limits.pool_capacity()));
    assert!(
        peak_conns <= u64::from(MAX_TOTAL),
        "connections exceeded the total limit"
    );
    assert!(granted.load(Ordering::SeqCst) > 0);
    assert_eq!(stats.leases, 0, "every lease was released");
    assert_eq!(sink.open.lock().unwrap().len(), stats.open_pools as usize);
}

#[test]
fn ten_concurrent_tenants_stay_within_pool_limits() {
    stress(10, 16);
}

#[test]
fn hundred_concurrent_tenants_stay_within_pool_limits() {
    stress(100, 32);
}

#[cfg(feature = "mysql")]
mod live {
    //! Live MySQL: one scratch database per tenant, queries through the crate's `PoolBudget` and
    //! `ConnectionSettings`, registered with the framework's `DatabaseManager`.
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Duration;

    use laravel::config::database::ConnectionConfig;
    use laravel::db::{self, AssertSqlSafe, DatabaseManager};
    use laravel::task;
    use laravel::time::ToSpan;
    use laravel_rust_tenancy_pro::pool::{ConnectionSink, PoolBudget, PoolError, PoolLimits};
    use laravel_rust_tenancy_pro::{
        ConnectionSettings, DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
    };

    const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
    const PER_POOL: u32 = 2;
    const MAX_TOTAL: u32 = 40;
    const ROUNDS: usize = 5;

    struct Server {
        host: String,
        user: String,
        password: String,
    }

    /// Splits `mysql://user:password@host:port/db` without ever printing it.
    fn parse(url: &str) -> Server {
        let rest = url.strip_prefix("mysql://").expect("a mysql:// URL");
        let (auth, tail) = rest.rsplit_once('@').expect("credentials in the URL");
        let (user, password) = auth.split_once(':').expect("user:password");
        let host = tail.split('/').next().unwrap();
        Server {
            host: host.into(),
            user: user.into(),
            password: password.into(),
        }
    }

    fn live_app() -> laravel::Application {
        let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
        laravel::Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_config(move |config, _| {
                let c = &mut config.database.connections;
                c.insert("setup".into(), ConnectionConfig::new(url.clone()));
                config.database.default = "setup".into();
            })
            .create()
    }

    struct ManagerSink<'a> {
        manager: &'a DatabaseManager,
        config: ConnectionConfig,
    }

    impl ConnectionSink for ManagerSink<'_> {
        fn register(&self, name: &str, _tenant: &Tenant, _max: u32) {
            self.manager.add_connection(name, self.config.clone());
        }
        fn unregister(&self, name: &str) {
            self.manager.remove_connection(name);
        }
    }

    fn db_name(prefix: &str, i: usize) -> String {
        format!("{prefix}_{i}")
    }

    async fn exec(sql: String) -> Result<(), String> {
        let setup = db::connection("setup").map_err(|e| e.to_string())?;
        setup
            .query(AssertSqlSafe(sql))
            .statement()
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn drop_all(n: usize) {
        for i in 0..n {
            let _ = exec(format!("DROP DATABASE IF EXISTS {}", db_name("tp_t002", i))).await;
        }
    }

    async fn count_tenant_connections() -> i64 {
        let setup = db::connection("setup").unwrap();
        setup
            .query(
                "SELECT COUNT(*) FROM information_schema.processlist WHERE db LIKE 'tp\\_t002\\_%'",
            )
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap_or(0)
    }

    struct Outcome {
        queries: u64,
        refused_retries: u64,
        cross: u64,
        peak_conns: i64,
        samples: u64,
    }

    async fn run(tenants: usize, concurrency: usize) -> Result<Outcome, String> {
        let server = parse(&std::env::var(URL).unwrap());
        for i in 0..tenants {
            let d = db_name("tp_t002", i);
            exec(format!("CREATE DATABASE {d}")).await?;
            exec(format!("CREATE TABLE {d}.owner (tag VARCHAR(32) NOT NULL)")).await?;
            exec(format!("INSERT INTO {d}.owner (tag) VALUES ('tenant-{i}')")).await?;
        }
        let all: Vec<Tenant> = (0..tenants)
            .map(|i| Tenant {
                id: TenantId::new(format!("t{i}")).unwrap(),
                status: TenantStatus::Active,
                database: TenantDatabase {
                    host: server.host.clone(),
                    name: DatabaseName::new(db_name("tp_t002", i)).unwrap(),
                    username: server.user.clone(),
                    password: Secret::new(server.password.clone()),
                    engine: None,
                },
            })
            .collect();
        let limits = PoolLimits::new(PER_POOL, MAX_TOTAL, 100).unwrap();
        let budget = PoolBudget::new(limits);
        let settings = ConnectionSettings {
            acquire_timeout: Duration::from_secs(20).into(),
            idle_timeout: Duration::from_secs(30).into(),
        };

        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU64::new(0));
        let samples = Arc::new(AtomicU64::new(0));
        let sampler = {
            let (stop, peak, samples) = (stop.clone(), peak.clone(), samples.clone());
            task::spawn(async move {
                while !stop.load(Ordering::SeqCst) {
                    let n = count_tenant_connections().await.max(0) as u64;
                    peak.fetch_max(n, Ordering::SeqCst);
                    samples.fetch_add(1, Ordering::SeqCst);
                    task::sleep(20.milliseconds()).await;
                }
            })
        };

        let (queries, retries, cross) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
        let result = task::map(0..tenants, concurrency, async |i| -> Result<(), String> {
            let tenant = &all[i];
            let config = settings
                .connection_config(tenant, PER_POOL)
                .map_err(|_| "bad host".to_string())?;
            for _ in 0..ROUNDS {
                let lease = loop {
                    let manager = db::manager();
                    let sink = ManagerSink {
                        manager: &manager,
                        config: config.clone(),
                    };
                    match budget.acquire(tenant, &sink) {
                        Ok(l) => break l,
                        Err(PoolError::Exhausted { .. }) => {
                            retries.fetch_add(1, Ordering::SeqCst);
                            task::sleep(10.milliseconds()).await;
                        }
                        Err(e) => return Err(format!("{e:?}")),
                    }
                };
                let conn = db::connection(lease.connection_name()).map_err(|e| e.to_string())?;
                let tag = conn
                    .query("SELECT tag FROM owner")
                    .scalar::<String>()
                    .await
                    .map_err(|e| e.to_string())?;
                let name = conn
                    .query("SELECT DATABASE()")
                    .scalar::<String>()
                    .await
                    .map_err(|e| e.to_string())?;
                queries.fetch_add(2, Ordering::SeqCst);
                if tag.as_deref() != Some(&format!("tenant-{i}")[..])
                    || name.as_deref() != Some(&db_name("tp_t002", i)[..])
                {
                    cross.fetch_add(1, Ordering::SeqCst);
                }
                drop(lease);
            }
            Ok(())
        })
        .await;
        stop.store(true, Ordering::SeqCst);
        let _ = sampler.await;
        result?;
        Ok(Outcome {
            queries: queries.load(Ordering::SeqCst),
            refused_retries: retries.load(Ordering::SeqCst),
            cross: cross.load(Ordering::SeqCst),
            peak_conns: i64::try_from(peak.load(Ordering::SeqCst)).unwrap(),
            samples: samples.load(Ordering::SeqCst),
        })
    }

    async fn scenario(tenants: usize, concurrency: usize) {
        drop_all(tenants).await;
        let outcome = run(tenants, concurrency).await;
        drop_all(tenants).await;
        let o = outcome.unwrap();
        println!(
            "MEASURED live tenants={tenants} concurrency={concurrency} queries={} \
             tenants_checked={tenants} cross_tenant_rows_seen={} budget_refusal_retries={} \
             peak_tenant_connections={} (max total {MAX_TOTAL}) processlist_samples={}",
            o.queries, o.cross, o.refused_retries, o.peak_conns, o.samples
        );
        assert_eq!(o.cross, 0, "a tenant saw another tenant's rows");
        assert!(
            o.peak_conns <= i64::from(MAX_TOTAL),
            "connections exceeded max total"
        );
        assert!(o.queries > 0);
    }

    #[laravel::test(app = live_app)]
    #[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
    async fn live_mysql_concurrent_tenants_see_only_their_own_rows() {
        scenario(10, 10).await;
        scenario(100, 40).await;
    }
}
