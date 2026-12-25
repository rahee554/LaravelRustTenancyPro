//! The framework's own database commands and test databases with tenancy on, on a central SQLite
//! file: the commands need `--database=<central>` (README, `docs/GUIDE.md`, `docs/AGENT-SETUP.md`).
//!
//! Run with `cargo test --features sqlite --test central_commands`.
#![cfg(all(feature = "laravel", feature = "sqlite"))]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::TenancyServiceProvider;
use laravel_rust_tenancy_pro::database::NO_TENANT_CONNECTION;

const CENTRAL: &str = "central";
const TABLES: &str = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN \
                      ('tenants', 'domains', 'tenant_seed_ledger', 'tenant_modules', 'tenant_deletions')";

/// A new directory for one test's central file, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(format!("tp_central_commands_{process}_{n}"));
        std::fs::create_dir_all(&path).expect("create the scratch directory");
        Self(path)
    }

    fn app(&self) -> ApplicationBuilder {
        let file = self.0.join("central.sqlite");
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SESSION_DRIVER", "database")
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&file).create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config.database.connections.insert(CENTRAL.into(), central);
                config.database.default = CENTRAL.into();
            })
            .with_providers(|providers| {
                providers.add(TenancyServiceProvider::new());
            })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn central_tables() -> i64 {
    let central = db::connection(CENTRAL).expect("the central connection is registered by name");
    let count = central.query(TABLES).scalar::<i64>().await;
    count.expect("the count runs").unwrap_or(0)
}

#[laravel::test]
async fn migrate_needs_the_central_connection_by_name() {
    let scratch = Scratch::new();
    let app = scratch.app().create();
    app.boot().await.expect("boots");

    for command in ["migrate", "migrate:status", "migrate:fresh"] {
        let refused = app.command(command).await;
        refused.assert_failed();
        refused.assert_error_output_contains(NO_TENANT_CONNECTION);
    }
    assert_eq!(
        app.scope(central_tables).await,
        0,
        "a refused command writes nothing"
    );

    app.command("migrate --database=central")
        .await
        .assert_successful();
    assert_eq!(app.scope(central_tables).await, 5);
    let status = app.command("migrate:status --database=central").await;
    status.assert_successful();
    status.assert_output_contains("create_tenants_table");
    // The word in the Status column; one table has it in its name.
    status.assert_output_missing(" pending");
}

/// `refresh_database()` gives each test its own copy of the central database, as the framework's
/// testing guide says: it picks the connection before tenancy closes the default one.
#[laravel::test]
async fn a_refreshed_test_database_is_the_central_one_and_starts_clean() {
    let scratch = Scratch::new();
    for _ in 0..2 {
        let app = scratch.app().refresh_database().create();
        app.boot().await.expect("boots");
        app.scope(async || {
            assert_eq!(central_tables().await, 5);
            assert!(
                db::default_connection().is_err(),
                "still closed outside a tenant"
            );
            let central = db::connection(CENTRAL).unwrap();
            let rows = "SELECT COUNT(*) FROM tenants";
            assert_eq!(central.query(rows).scalar::<i64>().await.unwrap(), Some(0));
            let add = "INSERT INTO tenants (id) VALUES ('acme')";
            central.query(add).statement().await.unwrap();
            assert_eq!(central.query(rows).scalar::<i64>().await.unwrap(), Some(1));
        })
        .await;
    }
}
