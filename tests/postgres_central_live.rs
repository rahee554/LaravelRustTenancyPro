//! The central tables on a live PostgreSQL server: the central migrations run once, and the
//! crate's own central SQL (tenant status, scheduled deletions, maintenance, rollouts) works there.
//!
//! Needs a disposable server and a login that may create databases:
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres?sslmode=disable cargo test
//! --features mysql,postgres --test postgres_central_live -- --ignored`. It makes and drops the scratch
//! database `tp_pg_central_sql`. Without the variable the test fails rather than pass unproven.

#![cfg(all(feature = "mysql", feature = "postgres"))]

use std::collections::BTreeSet;
use std::sync::Mutex;

use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Connection, Migrations};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::backend::{BackendError, BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::maintenance::{
    MaintenanceScope, MaintenanceState, MaintenanceStore, SqlMaintenanceStore,
};
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::ops::admin::{AdminError, CentralTenants, set_status};
use laravel_rust_tenancy_pro::ops::delete::{DeletionSchedule, SqlDeletionSchedule};
use laravel_rust_tenancy_pro::rolling::{
    Resumed, RolloutError, RolloutPlan, RolloutState, Rollouts, TenantState,
};
use laravel_rust_tenancy_pro::run_each::CancelToken;
use laravel_rust_tenancy_pro::{Domain, Target, TenancyBackend, TenantId, TenantStatus};

const URL: &str = "TENANCY_PG_URL";
const SCRATCH: &str = "tp_pg_central_sql";

fn live_app() -> laravel::Application {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let (server, _) = path.rsplit_once('/').expect("a URL that names a database");
    let scratch = format!("{server}/{SCRATCH}?{query}");
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("setup".into(), ConnectionConfig::new(url.clone()));
            connections.insert("central".into(), ConnectionConfig::new(scratch.clone()));
            config.database.default = "central".into();
        })
        .create()
}

/// Unprepared: `CREATE DATABASE` and `DROP DATABASE` refuse a transaction block.
async fn run(conn: &Connection, sql: &str) {
    let query = conn.query(AssertSqlSafe(sql.to_owned())).unprepared();
    query.await.unwrap();
}

async fn count(conn: &Connection, sql: &str) -> i64 {
    let query = conn.query(AssertSqlSafe(sql.to_owned()));
    query.scalar::<i64>().await.unwrap().unwrap()
}

async fn migrate(central: &Connection) {
    let mut set = Migrations::default();
    set.add(central_migrations());
    let migrator = Migrator {
        connection: central.clone(),
        migrations: &set,
    };
    assert_eq!(migrator.migrate(|_| {}).await.unwrap(), 12);
    assert_eq!(migrator.migrate(|_| {}).await.unwrap(), 0, "a second run");
}

async fn statuses(central: &Connection) {
    let on_central = CentralTenants {
        connection: "central",
        database: SCRATCH,
    };
    let set = |id: &'static str, status| set_status(on_central, id, status);
    let before = set("acme", TenantStatus::Active).await.unwrap();
    assert_eq!(before, TenantStatus::Suspended);
    let active = "SELECT COUNT(*) FROM tenants WHERE status = 'active'";
    assert_eq!(count(central, active).await, 1);
    assert_eq!(
        count(central, "SELECT COUNT(*) FROM tenant_deletions").await,
        1,
        "activating removes only that tenant's scheduled deletion"
    );
    assert!(set("half", TenantStatus::Active).await.is_err());
    assert!(set("self", TenantStatus::Active).await.is_err());
    let missing = set("ghost", TenantStatus::Active).await;
    assert!(matches!(missing, Err(AdminError::Unknown(_))));
    assert_eq!(count(central, active).await, 1);
}

async fn deletions() {
    let store = SqlDeletionSchedule::new("central");
    let acme = TenantId::new("acme").unwrap();
    let other = TenantId::new("other").unwrap();
    store.schedule(&acme, 100).await.unwrap();
    store.schedule(&acme, 200).await.unwrap();
    store.schedule(&acme, 200).await.unwrap();
    store.schedule(&other, 100).await.unwrap();
    assert_eq!(store.due(100).await.unwrap().len(), 1);
    assert_eq!(store.due(200).await.unwrap().len(), 2);
    store.cancel(&acme).await.unwrap();
    store.cancel(&acme).await.unwrap();
    let due = store.due(200).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, other);
    store.schedule(&acme, 300).await.unwrap();
}

async fn maintenance() {
    let store = SqlMaintenanceStore::new("central");
    let scope = MaintenanceScope::Tenant(TenantId::new("acme").unwrap());
    let state = MaintenanceState::new(Some("back soon".into()), Some(60), 1).unwrap();
    store.put(&scope, &state).await.unwrap();
    store.put(&scope, &state).await.unwrap();
    let later = MaintenanceState::new(None, None, 2).unwrap();
    store.put(&scope, &later).await.unwrap();
    store.load().await.unwrap();
    assert!(store.remove(&scope).await.unwrap());
    assert!(!store.remove(&scope).await.unwrap());
}

/// Tenants in memory: only the rollout's own tables are on the server. The first try of `acme`
/// fails.
#[derive(Default)]
struct Memory {
    tried: Mutex<BTreeSet<Target>>,
    done: Mutex<BTreeSet<Target>>,
}

impl TenancyBackend for Memory {
    fn tenant_for_domain<'a>(
        &'a self,
        _domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn expected_migrations<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec!["core_1".to_owned()]) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let done = self.done.lock().unwrap().contains(target);
            Ok(done.then(|| "core_1".to_owned()).into_iter().collect())
        })
    }

    fn pending_seeders<'a>(
        &'a self,
        _target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        _pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let first = self.tried.lock().unwrap().insert(target.clone());
            if first && *target == Target::Tenant("acme".to_owned()) {
                return Err(BackendError::new("ordered by the test"));
            }
            self.done.lock().unwrap().insert(target.clone());
            Ok(())
        })
    }
}

/// `acme` is the only active tenant, so it is the canary; the others are skipped or created later.
async fn rollout(central: &Connection) {
    let backend = Memory::default();
    let token = CancelToken::default();
    let rollouts = Rollouts::new("central");
    let worker = rollouts.start(&RolloutPlan::default()).await.unwrap();
    let second = rollouts.start(&RolloutPlan::default()).await.unwrap_err();
    assert_eq!(second, RolloutError::Unfinished);
    assert_eq!(rollouts.pause().await, Ok(RolloutState::Paused));
    let left = worker.run(&backend, &token).await;
    assert_eq!(left, Ok(RolloutState::Paused));
    let Resumed::Work(worker) = rollouts.resume().await.unwrap() else {
        panic!("nobody works on it");
    };
    let stopped = worker.run(&backend, &token).await;
    assert_eq!(stopped, Ok(RolloutState::CanaryFailed));
    run(
        central,
        "INSERT INTO tenants (id, status) VALUES ('new', 'active')",
    )
    .await;
    let Resumed::Work(worker) = rollouts.retry().await.unwrap() else {
        panic!("nobody works on it");
    };
    let end = worker.run(&backend, &token).await;
    assert_eq!(end, Ok(RolloutState::Completed));
    let status = rollouts.status().await.unwrap().unwrap();
    assert_eq!(status.count(TenantState::Done), 2, "{status:?}");
    assert_eq!(status.count(TenantState::Skipped), 3, "{status:?}");
}

#[laravel::test(app = live_app)]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn the_central_tables_and_their_statements_work_on_postgresql() {
    let setup = laravel::db::connection("setup").unwrap();
    run(&setup, &format!("DROP DATABASE IF EXISTS {SCRATCH}")).await;
    run(&setup, &format!("CREATE DATABASE {SCRATCH}")).await;
    let central = laravel::db::connection("central").unwrap();
    migrate(&central).await;
    run(
        &central,
        &format!(
            "INSERT INTO tenants (id, status, database, provisioning) VALUES \
             ('acme', 'suspended', 't_acme', false), ('other', 'suspended', NULL, false), \
             ('half', 'inactive', 't_half', true), ('self', 'inactive', '{SCRATCH}', false)"
        ),
    )
    .await;
    deletions().await;
    statuses(&central).await;
    maintenance().await;
    rollout(&central).await;
    // The foreign key takes the schedule with the tenant.
    run(&central, "DELETE FROM tenants WHERE id = 'other'").await;
    let left = count(&central, "SELECT COUNT(*) FROM tenant_deletions").await;
    assert_eq!(left, 0);
    laravel::db::manager().purge("central");
    run(
        &setup,
        &format!("DROP DATABASE IF EXISTS {SCRATCH} WITH (FORCE)"),
    )
    .await;
}
