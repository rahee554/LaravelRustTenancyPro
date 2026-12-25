//! `tenant:drop` checks on the locked row (H1, M2) and, against a live server, the H1 refusal of
//! `drop_tenant` itself.

use laravel::config::database::ConnectionConfig;
use laravel::db::Connection;

use super::*;
use crate::mysql::admin::endpoint::admin_endpoint;
use crate::mysql::settings::test_settings;

fn db() -> DatabaseName {
    DatabaseName::new("tenant_acme").unwrap()
}

fn row() -> TenantRow {
    TenantRow {
        id: "acme".into(),
        database: Some("tenant_acme".into()),
        status: "inactive".into(),
        mode: Some("dedicated".into()),
        host: None,
        port: None,
        username: Some("u_tenant_acme".into()),
        password: Some("pw".into()),
        user_host: Some("10.0.%".into()),
        engine: None,
    }
}

fn admin() -> ServerEndpoint {
    ServerEndpoint::parse("db.internal").unwrap()
}

#[test]
fn only_the_generated_user_is_recognised() {
    let db = db();
    assert_eq!(
        is_generated_user(&db, Some("u_tenant_acme"))
            .unwrap()
            .as_str(),
        "u_tenant_acme"
    );
    assert!(is_generated_user(&db, Some("ops_user")).is_none());
    assert!(is_generated_user(&db, None).is_none());
    let other = DatabaseName::new("tenant_other").unwrap();
    assert!(is_generated_user(&other, Some("u_tenant_acme")).is_none());
}

/// A purge reads the schedule again on the locked tenant: cancelled, moved or unreadable is not due.
#[test]
fn a_purge_drops_only_on_a_schedule_that_is_still_due() {
    assert!(is_due(Some(100), 100));
    assert!(is_due(Some(0), 100));
    assert!(!is_due(Some(101), 100), "moved to later");
    assert!(!is_due(None, 100), "cancelled");
    assert!(!is_due(Some(-1), 100), "not a time the package wrote");
}

/// Security review M2: exactly the account made at create, at the host stored then.
#[test]
fn the_account_dropped_is_the_stored_user_at_the_stored_host() {
    let (user, host) = plan_drop(&test_settings(), &row(), &db(), &admin())
        .unwrap()
        .unwrap();
    assert_eq!((user.as_str(), host.as_str()), ("u_tenant_acme", "10.0.%"));
    assert_eq!(
        sql::drop_user(&user, &host),
        "DROP USER IF EXISTS 'u_tenant_acme'@'10.0.%'",
        "not the host currently configured"
    );
    let mut operator = row();
    operator.user_host = None;
    assert_eq!(
        plan_drop(&test_settings(), &operator, &db(), &admin()).unwrap(),
        None
    );
    let mut bad = row();
    bad.user_host = Some("x'@'%".into());
    assert!(plan_drop(&test_settings(), &bad, &db(), &admin()).is_err());
}

/// Security review H1: never DROP on a server that is not the tenant's.
#[test]
fn a_tenant_on_another_server_is_never_dropped_through_the_admin_connection() {
    let mut r = row();
    r.host = Some("tenant-db-2".into());
    let err = plan_drop(&test_settings(), &r, &db(), &admin())
        .unwrap_err()
        .to_string();
    assert!(err.contains("not supported yet"), "{err}");
    let mut r = row();
    r.port = Some(3307);
    assert!(plan_drop(&test_settings(), &r, &db(), &admin()).is_err());
    let elsewhere = ServerEndpoint::parse("central-db:3306").unwrap();
    assert!(plan_drop(&test_settings(), &row(), &db(), &elsewhere).is_err());
    let mut r = row();
    r.host = Some("DB.Internal:3306".into());
    assert!(plan_drop(&test_settings(), &r, &db(), &admin()).is_ok());
}

/// Runs the post-lock half of `drop_tenant` on `row` with a recorder in place of the admin DDL.
/// Returns the outcome and every drop the recorder saw, as `(database, user@host)`.
async fn drop_recorded(row: &TenantRow) -> (BackendResult<()>, Vec<(String, Option<String>)>) {
    let seen = std::cell::RefCell::new(Vec::new());
    let out = check_and_drop(
        &test_settings(),
        row,
        &db(),
        &admin(),
        async |db: &DatabaseName, account: Option<&(DbUser, DbHost)>| {
            let account = account.map(|(u, h)| format!("{}@{}", u.as_str(), h.as_str()));
            seen.borrow_mut().push((db.as_str().to_owned(), account));
            Ok(())
        },
    )
    .await;
    (out, seen.into_inner())
}

/// A tenant stored on another engine is never dropped on the MySQL server, even when its row names
/// that server.
#[laravel::test]
async fn a_tenant_on_another_engine_is_never_dropped_here() {
    for (engine, dropped) in [
        ("mysql", true),
        ("mariadb", true),
        ("pgsql", false),
        ("sqlite", false),
        ("oracle", false),
    ] {
        let mut r = row();
        r.engine = Some(engine.into());
        r.host = Some("db.internal".into());
        r.port = Some(3306);
        let (out, seen) = drop_recorded(&r).await;
        assert_eq!(out.is_ok(), dropped, "{engine}");
        assert_eq!(seen.len(), usize::from(dropped), "{engine}");
    }
}

/// Security review H1 through the code `drop_tenant` runs once the row is locked: a row stored on
/// another server is refused and no DROP is issued. Control: the same row on the admin server is
/// dropped, with its generated account.
#[laravel::test]
async fn drop_tenant_refuses_a_row_on_another_server_before_any_drop() {
    for (host, port) in [(Some("tenant-db-2"), None), (None, Some(3307))] {
        let mut r = row();
        r.host = host.map(str::to_owned);
        r.port = port;
        let (out, seen) = drop_recorded(&r).await;
        let err = out.unwrap_err().to_string();
        assert!(
            err.contains("not supported yet"),
            "{host:?}:{port:?}: {err}"
        );
        assert!(seen.is_empty(), "no DROP was issued: {seen:?}");
    }
    let (out, seen) = drop_recorded(&row()).await;
    out.unwrap();
    assert_eq!(
        seen,
        vec![(
            "tenant_acme".to_owned(),
            Some("u_tenant_acme@10.0.%".to_owned())
        )]
    );
}

#[test]
fn the_locked_row_must_name_the_database_being_dropped() {
    let mut r = row();
    r.database = Some("tenant_other".into());
    assert!(plan_drop(&test_settings(), &r, &db(), &admin()).is_err());
    r.database = None;
    assert!(plan_drop(&test_settings(), &r, &db(), &admin()).is_err());
}

#[test]
fn active_and_non_dedicated_tenants_are_refused_inside_the_transaction() {
    assert!(guard("active", Some("dedicated")).is_err());
    assert!(guard("inactive", Some("dedicated")).is_ok());
    assert!(guard("suspended", Some("dedicated")).is_ok());
    assert!(guard("inactive", Some("default")).is_err());
    assert!(guard("inactive", None).is_err());
    assert!(guard("inactive", Some("Dedicated")).is_err());
}

/// The live server: `mysql://user:password@host/database`. The account needs `CREATE` and `DROP`
/// on the two scratch databases below; the database in the URL is only used to connect.
const LIVE_URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
const LIVE_CENTRAL: &str = "tp_h1_central";
const LIVE_TENANT: &str = "tp_h1_tenant";

/// `mysql` (central and admin, as in `test_settings()`) on the scratch central database, and
/// `h1_setup` on the URL as given, to make that database.
fn live_app() -> laravel::Application {
    let url = std::env::var(LIVE_URL).unwrap_or_else(|_| {
        panic!("set {LIVE_URL}=mysql://user:password@host/database to run this test")
    });
    let (base, query) = url.split_once('?').unwrap_or((url.as_str(), ""));
    let (server, _) = base
        .rsplit_once('/')
        .filter(|(server, _)| server.contains("://"))
        .unwrap_or_else(|| panic!("{LIVE_URL} must name a database"));
    let query = if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    let central = format!("{server}/{LIVE_CENTRAL}{query}");
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("mysql".into(), ConnectionConfig::new(central.clone()));
            connections.insert("h1_setup".into(), ConnectionConfig::new(url.clone()));
            config.database.default = "mysql".into();
        })
        .create()
}

async fn run(conn: &Connection, sql: &str) {
    conn.query(AssertSqlSafe(sql.to_owned()))
        .statement()
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn tenant_database_exists(conn: &Connection) -> bool {
    conn.query("SELECT 1 FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?")
        .bind(LIVE_TENANT)
        .scalar::<i64>()
        .await
        .unwrap()
        .is_some()
}

async fn tenant_rows(conn: &Connection) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {LIVE_CENTRAL}.tenants WHERE id = 'h1'");
    conn.query(AssertSqlSafe(sql))
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0)
}

/// Security review H1, end to end: a row stored on another server is refused by `drop_tenant`, and
/// its database and record stay. Control: the same row on the admin server is dropped.
#[laravel::test(app = live_app)]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn drop_tenant_refuses_a_row_stored_on_another_server_and_drops_nothing() {
    let setup = laravel::db::connection("h1_setup").unwrap();
    run(&setup, &format!("DROP DATABASE IF EXISTS {LIVE_CENTRAL}")).await;
    run(&setup, &format!("DROP DATABASE IF EXISTS {LIVE_TENANT}")).await;
    run(&setup, &format!("CREATE DATABASE {LIVE_CENTRAL}")).await;
    run(&setup, &format!("CREATE DATABASE {LIVE_TENANT}")).await;
    run(
        &setup,
        &format!(
            "CREATE TABLE {LIVE_CENTRAL}.tenants (id VARCHAR(255) NOT NULL PRIMARY KEY, \
             `database` VARCHAR(255) NULL, status VARCHAR(16) NOT NULL, \
             database_mode VARCHAR(16) NULL, db_host VARCHAR(255) NULL, \
             db_port SMALLINT UNSIGNED NULL, db_username VARCHAR(64) NULL, \
             db_password VARCHAR(255) NULL, db_user_host VARCHAR(255) NULL, \
             db_engine VARCHAR(16) NULL)"
        ),
    )
    .await;
    run(
        &setup,
        &format!(
            "INSERT INTO {LIVE_CENTRAL}.tenants (id, `database`, status, database_mode, db_host) \
             VALUES ('h1', '{LIVE_TENANT}', 'inactive', 'dedicated', 'h1-other-server.invalid')"
        ),
    )
    .await;

    let mut settings = test_settings();
    let id = TenantId::new("h1").unwrap();
    let database = DatabaseName::new(LIVE_TENANT).unwrap();
    let err = drop_tenant(&settings, &id, &database)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("not supported yet") && err.contains("`h1-other-server.invalid`"),
        "{err}"
    );
    assert!(tenant_database_exists(&setup).await, "no DROP was sent");
    assert_eq!(tenant_rows(&setup).await, 1, "the record stays");

    // Control: the same row with no host of its own, the default being the admin server.
    settings.server.host = admin_endpoint(&settings).unwrap().to_string();
    let sql = format!("UPDATE {LIVE_CENTRAL}.tenants SET db_host = NULL WHERE id = 'h1'");
    run(&setup, &sql).await;
    assert!(drop_tenant(&settings, &id, &database).await.unwrap());
    assert!(!tenant_database_exists(&setup).await);
    assert_eq!(tenant_rows(&setup).await, 0);
    let again = drop_tenant(&settings, &id, &database).await.unwrap();
    assert!(!again, "the record was already gone");

    run(&setup, &format!("DROP DATABASE IF EXISTS {LIVE_CENTRAL}")).await;
}
