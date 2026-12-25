//! The module store's row lock on live MySQL 8 or MariaDB and PostgreSQL. It makes and drops the
//! database `tp_modlock_central`. Use a throw-away server: the login must be able to create it.
//!
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database cargo test --features
//! mysql --test module_store_live -- --ignored`
//!
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres cargo test --features postgres
//! --test module_store_live -- --ignored`. A password with `@`, `:` or `/` must not be
//! percent-encoded here.

#![cfg(any(feature = "mysql", feature = "postgres"))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::container::{Registrar, resolve};
use laravel::db::{self, AssertSqlSafe, Migrations, Values, col};
use laravel::foundation::ServiceProvider;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::commands::TenantModuleStore;
use laravel_rust_tenancy_pro::module_rules::{Change, Rules};
use laravel_rust_tenancy_pro::module_store::TenancyModules;
use laravel_rust_tenancy_pro::seeding::ModuleSeeders;
use laravel_rust_tenancy_pro::{
    ModuleCatalog, ModuleMigrations, ModuleSpec, TenancyServiceProvider, TenantId,
};

const CENTRAL: &str = "tp_modlock_central";

struct Modules;

impl ServiceProvider for Modules {
    fn register(&self, app: &mut Registrar) {
        let extra = ModuleSpec::new("extra").expect("a key");
        let catalog = ModuleCatalog::new([extra]).expect("a catalog");
        let migrations = ModuleMigrations::new()
            .register("core", <Migrations as Default>::default)
            .register("extra", <Migrations as Default>::default);
        TenancyModules::new(catalog, migrations, ModuleSeeders::new()).register(app);
    }
}

/// `user`, `password`, `host`, `port` and the database of `variable`.
fn parts(variable: &str) -> (String, String, String, u16, String) {
    let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable}"));
    let rest = url.split_once("://").expect("a URL").1;
    let (login, rest) = rest.rsplit_once('@').expect("credentials in the URL");
    let (user, password) = login.split_once(':').expect("user:password");
    let (endpoint, path) = rest.split_once('/').expect("a database in the URL");
    let (host, port) = endpoint.rsplit_once(':').expect("host:port");
    let database = path.split('?').next().unwrap_or_default();
    let port = port.parse().expect("a port");
    (
        user.to_owned(),
        password.to_owned(),
        host.to_owned(),
        port,
        database.to_owned(),
    )
}

/// A rule saved while a change waits for the tenant's row counts for that change. Without the
/// lock the change does not wait; with the rules read before it, the module is turned off.
async fn a_change_waits_for_the_row(
    admin: ConnectionConfig,
    central: ConnectionConfig,
    drop: &str,
) {
    let app = laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("admin".into(), admin.clone());
            connections.insert("central".into(), central.clone());
            config.database.default = "central".into();
        })
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
            providers.add(Modules);
        })
        .create();
    app.boot().await.expect("boots");
    let drop = drop.to_owned();
    app.scope(async || {
        let server = db::connection("admin").expect("the server");
        for statement in [drop.clone(), format!("CREATE DATABASE {CENTRAL}")] {
            let done = server.query(AssertSqlSafe(statement)).unprepared().await;
            done.expect("the scratch database");
        }
    })
    .await;
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.scope(async || {
        let conn = db::connection("central").expect("central");
        // The console's table, which its own migrations make.
        conn.query(
            "CREATE TABLE tenancy_admin_defaults (name VARCHAR(80) PRIMARY KEY, \
             value VARCHAR(190) NOT NULL, actor VARCHAR(64) NOT NULL, updated_at BIGINT NOT NULL)",
        )
        .statement()
        .await
        .expect("a table");
        let row = Values::new()
            .set("id", "acme")
            .set("name", "Acme")
            .set("database", "acme")
            .set("status", "active");
        conn.table("tenants").insert(row).await.expect("a tenant");
        let store = resolve::<dyn TenantModuleStore>().await.expect("a store");
        let id = TenantId::new("acme").expect("an id");

        // Two first writers on an empty table: exactly one saves.
        let rules = Rules::default();
        let first = store.save_rules(&rules, "a", 0);
        let second = store.save_rules(&rules, "b", 0);
        let (first, second) = futures_util::future::join(first, second).await;
        let saved = [first.expect("answers"), second.expect("answers")];
        assert_eq!(saved.iter().filter(|s| **s).count(), 1, "{saved:?}");

        let on = Change::On("extra".into());
        store.change(&id, &on, "t").await.expect("stored");

        let released = AtomicBool::new(false);
        let holder = async {
            conn.transaction(async |_| {
                conn.table("tenants")
                    .filter(col("id").eq("acme"))
                    .update(Values::new().set("name", "Held"))
                    .await?;
                laravel::task::sleep(Duration::from_millis(1500)).await;
                let rule = Values::new()
                    .set("name", "module:extra")
                    .set("value", "always")
                    .set("actor", "t")
                    .set("updated_at", 0_i64);
                conn.table("tenancy_admin_defaults").insert(rule).await?;
                released.store(true, Ordering::SeqCst);
                Ok::<_, laravel::Error>(())
            })
            .await
        };
        let changer = async {
            laravel::task::sleep(Duration::from_millis(500)).await;
            let off = Change::Off("extra".into());
            let done = store.change(&id, &off, "t").await;
            (done, released.load(Ordering::SeqCst))
        };
        let (held, (done, waited)) = futures_util::future::join(holder, changer).await;
        held.expect("the holder commits");
        assert!(waited, "the change did not wait for the tenant's row");
        let done = done.expect("stored").expect("the tenant");
        assert!(done.is_err(), "{done:?}");
    })
    .await;
    app.scope(async || {
        db::manager().purge("central");
        let server = db::connection("admin").expect("the server");
        let done = server.query(AssertSqlSafe(drop)).unprepared().await;
        done.expect("dropped");
    })
    .await;
}

#[cfg(feature = "mysql")]
#[laravel::test]
#[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn the_row_lock_holds_on_mysql() {
    let (user, password, host, port, named) = parts("TENANCY_PRO_TEST_MYSQL_URL");
    let options = |database: &str| {
        laravel::config::database::MySqlOptions::new()
            .host(host.as_str())
            .port(port)
            .username(user.as_str())
            .password(password.as_str())
            .database(database)
    };
    let admin = ConnectionConfig::mysql(options(&named));
    let central = ConnectionConfig::mysql(options(CENTRAL));
    a_change_waits_for_the_row(
        admin,
        central,
        &format!("DROP DATABASE IF EXISTS {CENTRAL}"),
    )
    .await;
}

#[cfg(feature = "postgres")]
#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn the_row_lock_holds_on_postgresql() {
    let (user, password, host, port, named) = parts("TENANCY_PG_URL");
    let options = |database: &str| {
        laravel::config::database::PostgresOptions::new()
            .host(host.as_str())
            .port(port)
            .username(user.as_str())
            .password(password.as_str())
            .database(database)
    };
    let admin = ConnectionConfig::postgres(options(&named));
    let central = ConnectionConfig::postgres(options(CENTRAL));
    let drop = format!("DROP DATABASE IF EXISTS {CENTRAL} WITH (FORCE)");
    a_change_waits_for_the_row(admin, central, &drop).await;
}
