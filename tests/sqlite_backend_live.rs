//! The package's backend on real SQLite files (ADR-0015): migrate, two runs at once, a lock held
//! by someone else, and the rows it must refuse. SQLite needs no server, so nothing is ignored.
//!
//! `cargo test --features sqlite,mysql --test sqlite_backend_live`

#![cfg(all(feature = "sqlite", feature = "laravel"))]

use std::path::PathBuf;
use std::sync::Arc;

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::db::{self, Migrations};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::backend::TenancyBackend;
use laravel_rust_tenancy_pro::middleware::TenantEngine;
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::module_store::TenancyModules;
use laravel_rust_tenancy_pro::ops::backup::TenantConnections;
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::queue::TenantLoader;
use laravel_rust_tenancy_pro::seeding::{SeedFuture, SeederFn};
use laravel_rust_tenancy_pro::sqlite::{SqliteDirectory, TenantFile};
use laravel_rust_tenancy_pro::{
    DatabaseName, ModuleCatalog, ModuleMigrations, ModuleSeeders, SeedTarget, TenantId,
};

laravel::db::migrations!(fn core_migrations = "tests/fixtures/tenant_migrations");

const CENTRAL: &str = "central";

fn scratch() -> PathBuf {
    std::env::temp_dir().join(format!("tp-sqlite-backend-{}", std::process::id()))
}

fn application() -> laravel::Application {
    let base = scratch();
    std::fs::create_dir_all(base.join("tenants")).expect("a scratch folder");
    let options = SqliteOptions::new()
        .filename(base.join("central.sqlite"))
        .create_if_missing(true);
    let directory = SqliteDirectory::new(&base.join("tenants")).expect("a directory");
    let seeder: SeederFn = Arc::new(|_: SeedTarget| -> SeedFuture { Box::pin(async { Ok(()) }) });
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let central = ConnectionConfig::sqlite(options);
            config.database.connections.insert(CENTRAL.into(), central);
            config.database.default = CENTRAL.into();
        })
        .with_services(move |app: &mut Registrar| {
            app.instance(TenantEngine::sqlite(directory));
            TenancyModules::new(
                ModuleCatalog::new([]).expect("core only"),
                ModuleMigrations::new().register("core", core_migrations),
                ModuleSeeders::new().register("core", seeder),
            )
            .with_backend()
            .register(app);
        })
        .create()
}

async fn central(sql: String) {
    db::connection(CENTRAL)
        .expect("the central connection")
        .query(laravel::db::AssertSqlSafe(sql))
        .statement()
        .await
        .expect("a central statement");
}

async fn row(id: &str, engine: &str, provisioning: u8) {
    central(format!(
        "INSERT INTO tenants (id, \"database\", status, database_mode, db_engine, db_host, \
         db_username, db_password, provisioning) VALUES ('{id}', 'tenant_{id}', 'active', \
         'dedicated', '{engine}', 'localhost:5432', 'u', 'p', {provisioning})"
    ))
    .await;
}

/// The empty file of the tenant `id`, and its path.
fn file_of(id: &str) -> PathBuf {
    let directory = SqliteDirectory::new(&scratch().join("tenants")).expect("a directory");
    let tenant = TenantId::new(id).expect("an id");
    directory.create_folder(&tenant).expect("a folder");
    let database = DatabaseName::new(format!("tenant_{id}")).expect("a name");
    let file = TenantFile::for_tenant(&directory, &tenant, &database).expect("a file path");
    std::fs::write(file.path(), b"").expect("an empty file");
    file.path().to_path_buf()
}

async fn path() {
    let mut set = Migrations::default();
    set.add(central_migrations());
    Migrator {
        connection: db::connection(CENTRAL).expect("the central connection"),
        migrations: &set,
    }
    .migrate(|_| {})
    .await
    .expect("central migrations");
    row("acme", "sqlite", 0).await;
    row("half", "sqlite", 1).await;
    row("pg", "pgsql", 0).await;
    let file = file_of("acme");
    file_of("half");

    let backend = laravel::resolve::<dyn TenancyBackend>()
        .await
        .expect("the backend");
    let target = Target::Tenant("acme".into());
    let expected = backend
        .expected_migrations(&target)
        .await
        .expect("expected");
    assert!(!expected.is_empty());
    let recorded = backend
        .recorded_migrations(&target)
        .await
        .expect("recorded");
    assert!(recorded.is_empty());

    // Another process holds the lock file: nothing runs.
    let mut name = file.into_os_string();
    name.push(".migrate-lock");
    let held = std::fs::File::create(PathBuf::from(name)).expect("the lock file");
    held.try_lock().expect("not locked yet");
    assert!(backend.apply_migrations(&target, &expected).await.is_err());
    drop(held);

    let (first, second) = futures_util::future::join(
        backend.apply_migrations(&target, &expected),
        backend.apply_migrations(&target, &expected),
    )
    .await;
    first.expect("the first run");
    second.expect("the run beside it");
    let recorded = backend
        .recorded_migrations(&target)
        .await
        .expect("recorded");
    assert_eq!(recorded, expected);
    let pending = backend.pending_seeders(&target).await.expect("pending");
    assert_eq!(pending, ["core"]);

    let half = Target::Tenant("half".into());
    assert!(backend.apply_migrations(&half, &expected).await.is_err());

    // A PostgreSQL tenant without a PostgreSQL stack is refused everywhere.
    let loader = laravel::resolve::<dyn TenantLoader>()
        .await
        .expect("the loader");
    let connections = laravel::resolve::<dyn TenantConnections>()
        .await
        .expect("the connections");
    let id = |text: &str| TenantId::new(text).expect("an id");
    assert!(loader.load(&id("acme")).await.expect("loads").is_some());
    assert!(loader.load(&id("pg")).await.is_err());
    // "half" says it is active although its create is not finished.
    assert!(loader.load(&id("half")).await.is_err());
    assert!(connections.connection("pg").await.is_err());
    let pg = Target::Tenant("pg".into());
    assert!(backend.expected_migrations(&pg).await.is_err());
}

#[laravel::test(app = application)]
async fn the_backend_migrates_sqlite_tenants_once_and_refuses_the_rest() {
    path().await;
    let _ = std::fs::remove_dir_all(scratch());
}
