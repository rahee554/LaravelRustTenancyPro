//! OPS-002 on a disposable server: a scheduled deletion is recorded, waits for its grace period, is
//! backed up and then drops that tenant only.
//!
//! Needs `mysqldump` on `PATH` and `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database`,
//! and runs with `cargo test --features mysql --test ops_backup -- --ignored`. It makes and drops the
//! scratch databases `tp_ops_central`, `tp_ops_gone` and `tp_ops_kept`.
#![cfg(feature = "mysql")]

mod backup_common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::container::{Registrar, resolve};
use laravel::db::{AssertSqlSafe, Migrations};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::backend::{BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
use laravel_rust_tenancy_pro::ops::admin::{CentralTenants, TenantAdmin, set_status};
use laravel_rust_tenancy_pro::ops::backup::{BackupSettings, SystemRunner, TenantConnections};
use laravel_rust_tenancy_pro::ops::delete::{
    BackupBeforeDrop, DeletionSchedule, NoBackup, PurgeOutcome, SECS_PER_DAY, ScheduledDeletion,
    cancel_deletion, purge_due, schedule_deletion,
};
use laravel_rust_tenancy_pro::seeding::ModuleSeeders;
use laravel_rust_tenancy_pro::{
    ConnectionSettings, ModuleCatalog, ModuleMigrations, Secret, TenancyBackend, TenantId,
    TenantStatus,
};

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const DBS: [&str; 3] = ["tp_ops_central", "tp_ops_gone", "tp_ops_kept"];
const NOW: u64 = 1_800_000_000;

fn live_app() -> laravel::Application {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let (server, _) = url.rsplit_once('/').expect("a URL that names a database");
    let (login, host) = server
        .trim_start_matches("mysql://")
        .rsplit_once('@')
        .expect("user:password@host");
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    let defaults = ServerDefaults {
        host: host.to_owned(),
        username: user.to_owned(),
        password: Secret::new(password),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(5).into(),
        idle_timeout: Duration::from_secs(60).into(),
    };
    let settings = MysqlSettings::new("central", DBS[0], defaults, timeouts)
        .expect("valid settings")
        .with_admin_connection("setup");
    let stack = MysqlTenancy::new(
        settings,
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new(),
        ModuleSeeders::new(),
    );
    let central = format!("{server}/{}", DBS[0]);
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let c = &mut config.database.connections;
            c.insert("setup".into(), ConnectionConfig::new(url.clone()));
            c.insert("central".into(), ConnectionConfig::new(central.clone()));
            config.database.default = "central".into();
        })
        .with_services(move |app: &mut Registrar| stack.register(app))
        .create()
}

async fn run(connection: &str, sql: impl Into<String>) {
    let sql = sql.into();
    laravel::db::connection(connection)
        .unwrap()
        .query(AssertSqlSafe(sql.clone()))
        .statement()
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn count(sql: &str) -> i64 {
    let conn = laravel::db::connection("setup").unwrap();
    let query = conn.query(AssertSqlSafe(sql.to_owned()));
    query.scalar::<i64>().await.unwrap().unwrap()
}

async fn database_exists(name: &str) -> bool {
    let sql =
        format!("SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = '{name}'");
    count(&sql).await == 1
}

async fn tenant(id: &str, database: &str) {
    run(
        "central",
        format!(
            "INSERT INTO tenants (id, name, `database`, database_mode, status) \
             VALUES ('{id}', '{id}', '{database}', 'dedicated', 'inactive')"
        ),
    )
    .await;
    run("setup", format!("CREATE DATABASE {database}")).await;
    run(
        "setup",
        format!("CREATE TABLE {database}.notes (body varchar(64))"),
    )
    .await;
    run(
        "setup",
        format!("INSERT INTO {database}.notes VALUES ('note-of-{id}')"),
    )
    .await;
}

/// The package's own schedule; the operator cancels right after the purge looked for the last time.
struct CancelledLast<'a> {
    inner: &'a dyn DeletionSchedule,
    looks: AtomicUsize,
}

impl DeletionSchedule for CancelledLast<'_> {
    fn schedule<'a>(&'a self, id: &'a TenantId, at: u64) -> BoxFuture<'a, BackendResult<()>> {
        self.inner.schedule(id, at)
    }
    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<()>> {
        self.inner.cancel(id)
    }
    fn due(&self, now: u64) -> BoxFuture<'_, BackendResult<Vec<ScheduledDeletion>>> {
        Box::pin(async move {
            let due = self.inner.due(now).await?;
            if self.looks.fetch_add(1, Ordering::Relaxed) == 2 {
                for item in &due {
                    self.inner.cancel(&item.id).await?;
                }
            }
            Ok(due)
        })
    }
    fn in_central_table(&self) -> bool {
        self.inner.in_central_table()
    }
}

async fn reset() {
    for db in DBS {
        run("setup", format!("DROP DATABASE IF EXISTS {db}")).await;
    }
}

#[laravel::test(app = live_app)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn a_scheduled_deletion_waits_backs_up_and_drops_only_its_tenant() {
    reset().await;
    run("setup", format!("CREATE DATABASE {}", DBS[0])).await;
    let mut set = Migrations::default();
    set.add(central_migrations());
    let central = laravel::db::connection("central").unwrap();
    let migrator = Migrator {
        connection: central,
        migrations: &set,
    };
    migrator.migrate(|_| {}).await.unwrap();
    tenant("gone", DBS[1]).await;
    tenant("kept", DBS[2]).await;

    let admin = resolve::<dyn TenantAdmin>().await.unwrap();
    let schedule = resolve::<dyn DeletionSchedule>().await.unwrap();
    let backend = resolve::<dyn TenancyBackend>().await.unwrap();
    let connections = resolve::<dyn TenantConnections>().await.unwrap();
    let dir = backup_common::dir("ops-live");
    let mut settings = BackupSettings::new(&dir);

    // Recorded, moved to the same time without an error, and nothing happens in the grace period.
    let mut at = 0;
    for _ in 0..2 {
        at = schedule_deletion(&*admin, &*schedule, "gone", Some("gone"), 2, NOW)
            .await
            .unwrap();
    }
    assert_eq!(at, NOW + 2 * SECS_PER_DAY);
    let missing = "tenancy-pro-no-such-tool".to_owned();
    let working = std::mem::replace(&mut settings.dump_program, missing);
    for (now, execute, want) in [
        (at - 1, true, None),
        (at, false, Some("Would purge")),
        (at, true, Some("hook failed")),
    ] {
        let hook = BackupBeforeDrop {
            backend: &*backend,
            connections: &*connections,
            runner: &SystemRunner,
            settings: &settings,
            unix_secs: now,
        };
        let report = purge_due(&*admin, &*schedule, &hook, now, execute)
            .await
            .unwrap();
        assert_eq!(report.len(), usize::from(want.is_some()), "{report:?}");
        assert!(report.iter().all(|e| e.line().contains(want.unwrap())));
        assert!(database_exists(DBS[1]).await, "not dropped: {want:?}");
    }

    // Due: a backup of that tenant only, then the drop.
    settings.dump_program = working;
    let hook = BackupBeforeDrop {
        backend: &*backend,
        connections: &*connections,
        runner: &SystemRunner,
        settings: &settings,
        unix_secs: at,
    };
    let report = purge_due(&*admin, &*schedule, &hook, at, true)
        .await
        .unwrap();
    assert!(
        matches!(report.as_slice(), [e] if matches!(e.outcome, PurgeOutcome::Purged(Some(_)))),
        "{report:?}"
    );
    let file = backup_common::listing(&dir);
    assert_eq!(file.len(), 1, "{file:?}");
    let dump = std::fs::read_to_string(dir.join(&file[0])).unwrap();
    assert!(dump.contains("note-of-gone") && !dump.contains("note-of-kept"));
    assert!(!database_exists(DBS[1]).await);
    assert_eq!(count("SELECT COUNT(*) FROM tp_ops_kept.notes").await, 1);
    assert!(schedule.due(u64::from(u32::MAX)).await.unwrap().is_empty());

    // Activating ends the schedule, so a later suspension has no old purge time.
    let far = u64::from(u32::MAX);
    schedule_deletion(&*admin, &*schedule, "kept", Some("kept"), 1, NOW)
        .await
        .unwrap();
    let central = CentralTenants {
        connection: "central",
        database: DBS[0],
    };
    assert_eq!(schedule.due(far).await.unwrap().len(), 1);
    for status in [TenantStatus::Active, TenantStatus::Suspended] {
        set_status(central, "kept", status).await.unwrap();
        assert!(schedule.due(far).await.unwrap().is_empty(), "{status:?}");
    }

    // Cancelling locks the tenant's row, in the server's own SQL.
    schedule_deletion(&*admin, &*schedule, "kept", Some("kept"), 1, NOW)
        .await
        .unwrap();
    cancel_deletion(&*admin, &*schedule, "kept").await.unwrap();
    assert!(schedule.due(far).await.unwrap().is_empty());

    // A cancel that has returned counts, also after the purge's last look: the drop reads the row
    // again under its own lock.
    let at = schedule_deletion(&*admin, &*schedule, "kept", Some("kept"), 1, NOW)
        .await
        .unwrap();
    let late = CancelledLast {
        inner: &*schedule,
        looks: AtomicUsize::new(0),
    };
    let report = purge_due(&*admin, &late, &NoBackup, at, true)
        .await
        .unwrap();
    assert_eq!(late.looks.load(Ordering::Relaxed), 3);
    assert_eq!(report[0].outcome, PurgeOutcome::SkippedUnscheduled);
    assert!(database_exists(DBS[2]).await, "not dropped");
    let id = TenantId::new("kept").unwrap();
    assert!(admin.find(&id).await.unwrap().is_some());

    // A tenant made later under the id of a dropped one does not inherit its schedule.
    tenant("gone", DBS[1]).await;
    schedule_deletion(&*admin, &*schedule, "gone", Some("gone"), 1, NOW)
        .await
        .unwrap();
    let id = TenantId::new("gone").unwrap();
    let database = admin.find(&id).await.unwrap().unwrap().database;
    assert!(admin.drop_tenant(&id, &database).await.unwrap());
    tenant("gone", DBS[1]).await;
    assert!(schedule.due(u64::from(u32::MAX)).await.unwrap().is_empty());

    reset().await;
    let _ = std::fs::remove_dir_all(&dir);
}
