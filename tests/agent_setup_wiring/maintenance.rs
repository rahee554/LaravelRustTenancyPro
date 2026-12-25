//! The generated application stops visitors of a tenant in maintenance. The wiring is the one
//! `tenancy:install` writes, with its central database in a SQLite file: a refused request never
//! gets as far as the tenant's own server, so none is needed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::config::Env;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, Values};
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};

use super::{ENV, tenancy};

const ORDERS: &str = "https://acme.test/orders";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(format!("tp_setup_maintenance_{process}_{n}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a folder");
        Self(path)
    }

    /// The generated application, with the central tables and the active tenant `acme`.
    async fn app(&self) -> Application {
        let app = self.unmigrated();
        app.boot().await.expect("boots");
        app.command("migrate --database=mysql")
            .await
            .assert_successful();
        app.scope(async || {
            let conn = db::connection("mysql").expect("central");
            let row = Values::new()
                .set("id", "acme")
                .set("database", "tenant_acme")
                .set("database_mode", "dedicated")
                .set("status", "active");
            conn.table("tenants").insert(row).await.expect("a tenant");
            let row = Values::new()
                .set("domain", "acme.test")
                .set("tenant_id", "acme");
            conn.table("domains").insert(row).await.expect("a domain");
        })
        .await;
        app
    }

    fn unmigrated(&self) -> Application {
        // Nothing listens there: a request that got as far would only fail.
        let closed = ("TENANT_DB_HOST", "127.0.0.1:1");
        let env: Env = ENV.into_iter().chain([closed]).collect();
        let wiring = tenancy::Wiring::from_env(&env).expect("complete settings");
        let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
        let file = self.0.join("central.sqlite");
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SESSION_DRIVER", "database")
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&file).create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config.database.connections.insert("mysql".into(), central);
                config.database.default = "mysql".into();
            })
            .with_providers(move |providers| {
                providers.add(http.provider());
            })
            .with_services(move |app| services.register(app))
            .with_routing(move |routing, _config| {
                routing.web(routes.web_routes());
                routing.routes(routes.central_routes());
            })
            .create()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[laravel::test]
async fn the_command_stops_visitors_of_a_newly_installed_application() {
    let scratch = Scratch::new();
    let app = scratch.app().await;
    app.command("tenant:maintenance on acme --confirm=acme --message=Moving --retry-after=120")
        .await
        .assert_successful();
    let page = app.get(ORDERS).await;
    page.assert_status(302);
    page.assert_header("location", "/maintenance");
    let page = app.get("https://acme.test/maintenance").await;
    page.assert_status(503);
    page.assert_header("retry-after", "120");
    assert!(page.text().contains("Moving"), "{}", page.text());
}

/// Before `migrate` there is no table, so nothing can be in maintenance: requests go on.
#[laravel::test]
async fn an_application_without_the_central_tables_does_not_answer_503() {
    let scratch = Scratch::new();
    let app = scratch.unmigrated();
    app.boot().await.expect("boots");
    let health = app.get("https://central.test/central/health").await;
    assert_eq!(health.text(), "central ok");
    let page = app.get("https://central.test/maintenance").await;
    page.assert_status(404);
}
