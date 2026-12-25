//! `tenant:db-users` on a live PostgreSQL server: create, rotate with the old login still working,
//! retire, and repair after a password changed by hand. Scratch objects `tp_dbrot_central`,
//! `tp_dbrot_a`, `tr_tp_dbrot_a`, `tq_tp_dbrot_a`.
//!
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres?sslmode=disable cargo test
//! --features postgres --test db_users_live_postgres -- --ignored`. Use a throw-away server: the
//! login needs `CREATEDB` and `CREATEROLE`. A password with `@`, `:` or `/` must not be
//! percent-encoded here.

#![cfg(feature = "postgres")]

use std::sync::Arc;
use std::time::Duration;

use laravel::config::database::{ConnectionConfig, PostgresOptions, SslMode};
use laravel::db::{AssertSqlSafe, Connection};
use laravel_rust_tenancy_pro::db_users::{Action, DbUsers};
use laravel_rust_tenancy_pro::postgres::{
    PgRoleSettings, PostgresConnectionSettings, PostgresDatabaseManager, PostgresDbAccounts,
};
use laravel_rust_tenancy_pro::{
    ConnectionSettings, DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
};

const URL: &str = "TENANCY_PG_URL";
const CENTRAL: &str = "tp_dbrot_central";
const DB: &str = "tp_dbrot_a";

/// Typed admin options from the URL (the command refuses a URL connection).
fn options(database: Option<&str>) -> PostgresOptions {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let rest = url.split_once("://").expect("a postgres:// URL").1;
    let (login, rest) = rest.rsplit_once('@').expect("credentials in the URL");
    let (user, password) = login.split_once(':').expect("user:password");
    let (endpoint, path) = rest.split_once('/').expect("a database in the URL");
    let (host, port) = endpoint.rsplit_once(':').expect("host:port");
    let named = path.split('?').next().unwrap_or_default();
    PostgresOptions::new()
        .host(host)
        .port(port.parse().expect("a port"))
        .username(user)
        .password(password)
        .database(database.unwrap_or(named))
        .ssl_mode(SslMode::Prefer)
}

fn timeouts() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    }
}

async fn run(conn: &Connection, sql: &str) {
    let _ = conn.query(AssertSqlSafe(sql.to_owned())).unprepared().await;
}

async fn reset() {
    let admin = laravel::db::connection("admin").unwrap();
    laravel::db::manager().purge("central");
    for db in [CENTRAL, DB] {
        run(
            &admin,
            &format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"),
        )
        .await;
    }
    for role in ["tr_tp_dbrot_a", "tq_tp_dbrot_a"] {
        run(&admin, &format!("DROP ROLE IF EXISTS {role}")).await;
    }
}

async fn stored() -> Tenant {
    let central = laravel::db::connection("central").unwrap();
    let row = central
        .query("SELECT db_username, db_password FROM tenants WHERE id = 'tpa'")
        .select_one()
        .await
        .unwrap()
        .unwrap();
    let user: String = row.try_get("db_username").unwrap();
    let password: String = row.try_get("db_password").unwrap();
    let options = options(None);
    Tenant {
        id: TenantId::new("tpa").unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase::new(
            format!("{}:{}", options.host, options.port),
            DatabaseName::new(DB).unwrap(),
            user,
            Secret::new(password),
        ),
    }
}

async fn logs_in(tenant: &Tenant) -> bool {
    let config = PostgresConnectionSettings::new(timeouts())
        .with_ssl_mode(SslMode::Prefer)
        .connection_config(tenant, 1)
        .expect("config");
    let conn = laravel::db::manager().connect(config).expect("connect");
    let ok = conn.query("SELECT 1").select().await.is_ok();
    conn.close().await;
    ok
}

async fn scenario() {
    reset().await;
    let admin = laravel::db::connection("admin").unwrap();
    run(&admin, &format!("CREATE DATABASE {CENTRAL}")).await;
    let central = laravel::db::connection("central").unwrap();
    // Only the columns `tenant:db-users` reads and writes.
    run(
        &central,
        "CREATE TABLE tenants (id varchar PRIMARY KEY, database varchar, database_mode varchar, \
         db_host varchar, db_port smallint, db_username varchar, db_password varchar, \
         db_user_host varchar, db_engine varchar, provisioning boolean NOT NULL DEFAULT false, \
         updated_at timestamp)",
    )
    .await;
    run(
        &central,
        &format!(
            "INSERT INTO tenants (id, database, database_mode) VALUES ('tpa', '{DB}', 'dedicated')"
        ),
    )
    .await;
    PostgresDatabaseManager::from_connection("admin", "tp_dbrot_")
        .expect("manager")
        .create(DB)
        .await
        .expect("create the tenant database");

    let accounts = PostgresDbAccounts::new(
        "admin",
        "tp_dbrot_",
        PgRoleSettings::default(),
        PostgresConnectionSettings::new(timeouts()).with_ssl_mode(SslMode::Prefer),
    );
    let users = DbUsers::new("central", Arc::new(accounts));

    users.run("tpa", Action::Create).await.expect("create");
    let first = stored().await;
    assert_eq!(first.database.username, "tr_tp_dbrot_a");
    assert!(logs_in(&first).await);

    users.run("tpa", Action::Rotate).await.expect("rotate");
    let second = stored().await;
    assert_eq!(second.database.username, "tq_tp_dbrot_a");
    assert!(logs_in(&second).await);
    assert!(logs_in(&first).await, "the old login still works");

    users.run("tpa", Action::Retire).await.expect("retire");
    assert!(!logs_in(&first).await);
    assert!(logs_in(&second).await);

    run(
        &admin,
        "ALTER ROLE tq_tp_dbrot_a PASSWORD 'changed-by-hand-0123456789'",
    )
    .await;
    assert!(
        !logs_in(&second).await,
        "needs password authentication on the server"
    );
    users.run("tpa", Action::Repair).await.expect("repair");
    assert!(logs_in(&stored().await).await);
    reset().await;
}

#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn create_rotate_retire_and_repair() {
    let admin = options(None);
    let central = options(Some(CENTRAL));
    let app = laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("admin".into(), ConnectionConfig::postgres(admin.clone()));
            connections.insert(
                "central".into(),
                ConnectionConfig::postgres(central.clone()),
            );
            config.database.default = "central".into();
        })
        .create();
    app.scope(scenario).await;
}
