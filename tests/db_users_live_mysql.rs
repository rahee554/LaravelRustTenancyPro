//! `tenant:db-users` on a live MySQL 8.0.21 or later: create, rotate with the old login still
//! working, retire, repair after a password changed by hand, and `tenant:drop` removing what is
//! left. Scratch objects `tp_dbrot_central`, `tp_dbrot_a`, `u_tp_dbrot_a`, `v_tp_dbrot_a`.
//!
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database cargo test --features
//! mysql --test db_users_live_mysql -- --ignored`. Use a throw-away server: the login needs
//! `CREATE USER` and grants. A password with `@`, `:` or `/` must not be percent-encoded here.

#![cfg(feature = "mysql")]

use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::db::{AssertSqlSafe, Connection};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::db_users::{Action, DbUsers};
use laravel_rust_tenancy_pro::mysql::{
    DbHost, DbUserSettings, MysqlBackend, MysqlSettings, MysqlTenancy, MysqlTenantAdmin,
    ServerDefaults, central_schema,
};
use laravel_rust_tenancy_pro::ops::admin::{create_tenant, drop_tenant};
use laravel_rust_tenancy_pro::queue::TenantLoader;
use laravel_rust_tenancy_pro::{
    CORE, ConnectionSettings, ModuleCatalog, ModuleMigrations, ModuleSeeders, Secret, Tenant,
    TenantId,
};

const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const CENTRAL: &str = "tp_dbrot_central";
const DB: &str = "tp_dbrot_a";

fn url() -> String {
    std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"))
}

fn settings() -> MysqlSettings {
    let url = url();
    let rest = url.strip_prefix("mysql://").expect("a mysql:// URL");
    let (login, rest) = rest.rsplit_once('@').expect("credentials in the URL");
    let (username, password) = login.split_once(':').expect("user:password");
    let server = ServerDefaults {
        host: rest.split(['/', '?']).next().unwrap_or_default().into(),
        username: username.into(),
        password: Secret::new(password),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    };
    MysqlSettings::new(CENTRAL, CENTRAL, server, timeouts).expect("settings")
}

/// Accounts on any host: the server may see a container's gateway, not `localhost`.
fn with_accounts(settings: MysqlSettings) -> MysqlSettings {
    settings.with_db_users(DbUserSettings {
        enabled: false,
        host: DbHost::new("%").expect("host"),
        max_user_connections: Some(5),
    })
}

async fn run(conn: &Connection, sql: String) {
    let _ = conn.query(AssertSqlSafe(sql)).statement().await;
}

async fn reset() {
    let setup = laravel::db::connection("tp_dbrot_setup").unwrap();
    for db in [CENTRAL, DB] {
        run(&setup, format!("DROP DATABASE IF EXISTS `{db}`")).await;
    }
    for user in ["u_tp_dbrot_a", "v_tp_dbrot_a"] {
        run(&setup, format!("DROP USER IF EXISTS '{user}'@'%'")).await;
    }
}

/// Whether the login stored in `tenant` opens its database.
async fn logs_in(tenant: &Tenant) -> bool {
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(1).into(),
    };
    let config = timeouts.connection_config(tenant, 1).expect("config");
    let conn = laravel::db::manager().connect(config).expect("connect");
    let ok = conn.query("SELECT 1").select().await.is_ok();
    conn.close().await;
    ok
}

#[laravel::test]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn rotate_retire_repair_and_drop() {
    let url = url();
    let (base, _) = url.rsplit_once('/').expect("a URL that names a database");
    let central_url = format!("{base}/{CENTRAL}");
    let stack = MysqlTenancy::new(
        with_accounts(settings()),
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new().register(CORE, no_migrations),
        ModuleSeeders::new(),
    );
    let loader = stack.loader();
    let backend = stack.backend();
    let app = laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let c = &mut config.database.connections;
            c.insert("tp_dbrot_setup".into(), ConnectionConfig::new(url.clone()));
            c.insert(CENTRAL.into(), ConnectionConfig::new(central_url.clone()));
            config.database.default = CENTRAL.into();
        })
        .with_services(move |app: &mut laravel::container::Registrar| stack.register(app))
        .create();
    app.scope(async move || {
        reset().await;
        scenario(backend, loader.as_ref()).await;
        reset().await;
    })
    .await;
}

laravel::db::migrations!(fn no_migrations = "tests/fixtures/tenant_migrations");

async fn scenario(backend: std::sync::Arc<MysqlBackend>, loader: &dyn TenantLoader) {
    let setup = laravel::db::connection("tp_dbrot_setup").unwrap();
    run(&setup, format!("CREATE DATABASE `{CENTRAL}`")).await;
    let central = laravel::db::connection(CENTRAL).unwrap();
    let schema = central_schema();
    let migrator = Migrator {
        connection: central.clone(),
        migrations: &schema,
    };
    migrator.migrate(|_| {}).await.expect("central migrations");

    let admin = MysqlTenantAdmin::new(std::sync::Arc::new(with_accounts(settings())), backend);
    create_tenant(
        &admin,
        "tpa",
        "tpa.example.test",
        DB,
        None,
        None,
        Secret::new(""),
    )
    .await
    .expect("create the tenant on the shared login");
    let users = laravel::resolve::<DbUsers>().await.expect("db users");
    let id = TenantId::new("tpa").unwrap();
    let load = async || loader.load(&id).await.expect("load").expect("tenant");

    users.run("tpa", Action::Create).await.expect("create");
    let first = load().await;
    assert_eq!(first.database.username, "u_tp_dbrot_a");
    assert!(logs_in(&first).await);

    users.run("tpa", Action::Rotate).await.expect("rotate");
    let second = load().await;
    assert_eq!(second.database.username, "v_tp_dbrot_a");
    assert!(logs_in(&second).await);
    assert!(logs_in(&first).await, "the old login still works");

    users.run("tpa", Action::Retire).await.expect("retire");
    assert!(!logs_in(&first).await);
    assert!(logs_in(&second).await);

    run(
        &setup,
        "ALTER USER 'v_tp_dbrot_a'@'%' IDENTIFIED BY 'changed-by-hand-0123456789'".into(),
    )
    .await;
    assert!(!logs_in(&second).await);
    users.run("tpa", Action::Repair).await.expect("repair");
    let third = load().await;
    assert_eq!(third.database.username, "u_tp_dbrot_a");
    assert!(logs_in(&third).await);

    run(
        &central,
        "UPDATE tenants SET status = 'suspended' WHERE id = 'tpa'".into(),
    )
    .await;
    drop_tenant(&admin, "tpa", Some("tpa")).await.expect("drop");
    let left = setup
        .query("SELECT COUNT(*) FROM mysql.user WHERE User IN ('u_tp_dbrot_a', 'v_tp_dbrot_a')")
        .scalar::<i64>()
        .await
        .unwrap();
    assert_eq!(left, Some(0), "no account of the tenant is left");
}
