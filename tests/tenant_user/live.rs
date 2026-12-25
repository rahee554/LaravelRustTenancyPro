//! Live canary for ISO-DBUSER-001: two tenants made by `tenant:create` with per-tenant users on.
//! Tenant A's connection, built by the same code the middleware uses, logs in as A's own user and
//! the server refuses it tenant B's table and the central database.
//!
//! Scratch objects: databases `tp_dbuser_central`, `tp_dbuser_a`, `tp_dbuser_b`, `tp_dbuser_c` and
//! the accounts `u_tp_dbuser_*`, dropped before and after the run, also when it fails. The account
//! host is set to `%` explicitly: through a published Docker port the server sees the bridge
//! gateway, not `localhost`. Never prints the URL or any password.

use std::sync::Arc;

use laravel::db::Connection;
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::mysql::{
    MysqlBackend, MysqlTenantAdmin, MysqlTenantLoader, central_schema,
};
use laravel_rust_tenancy_pro::ops::admin::{create_tenant, drop_tenant};
use laravel_rust_tenancy_pro::queue::TenantLoader;
use laravel_rust_tenancy_pro::{
    CORE, ModuleCatalog, ModuleMigrations, ModuleSeeders, Secret, Tenant, TenantId,
};

use super::support::{
    CENTRAL, check, count, denied, err, live_app, reset, run, settings, tenant_connection,
};

laravel::db::migrations!(fn tenant_migrations = "tests/fixtures/tenant_migrations");

const USER_SQL: &str = "SELECT COUNT(*) FROM mysql.user WHERE User = ?";

/// The MariaDB refusal from `create_limited_user` (`src/mysql/user.rs`), as `tenant:create` returns it.
const MARIADB_REFUSAL: &str = "per-tenant DB users need MySQL 8.0.18+";

/// The central database with its schema.
async fn central_db(setup: &Connection) -> Result<(), String> {
    run(setup, format!("CREATE DATABASE `{CENTRAL}`")).await?;
    let central = laravel::db::connection(CENTRAL).map_err(err("central"))?;
    let schema = central_schema();
    let migrator = Migrator {
        connection: central.clone(),
        migrations: &schema,
    };
    migrator
        .migrate(|_| {})
        .await
        .map(|_| ())
        .map_err(err("central migrations"))
}

/// The central schema, then tenants `tpa` and `tpb` through `tenant:create`, loaded back.
async fn create_two(admin: &MysqlTenantAdmin, setup: &Connection) -> Result<Vec<Tenant>, String> {
    central_db(setup).await?;
    for (id, db) in [("tpa", "tp_dbuser_a"), ("tpb", "tp_dbuser_b")] {
        let domain = format!("{id}.example.test");
        create_tenant(admin, id, &domain, db, None, None, Secret::new(""))
            .await
            .map_err(|e| format!("create {id}: {e}"))?;
    }
    let loader = MysqlTenantLoader::new(settings());
    let mut tenants = Vec::new();
    for id in ["tpa", "tpb"] {
        let id = TenantId::new(id).map_err(|e| e.to_string())?;
        let tenant = loader.load(&id).await.map_err(|e| e.to_string())?;
        tenants.push(tenant.ok_or("tenant row missing")?);
    }
    Ok(tenants)
}

/// Each tenant logs in as its own user; the server refuses A everything outside A's database.
async fn canary(a: &Tenant, b: &Tenant) -> Result<(), String> {
    check(
        a.database.username == "u_tp_dbuser_a",
        "A logs in as its own user",
    )?;
    check(
        b.database.username == "u_tp_dbuser_b",
        "B logs in as its own user",
    )?;
    let secrets = [a.database.password.expose(), b.database.password.expose()];
    let long = secrets.iter().all(|p| p.chars().count() >= 20);
    check(long, "generated password length")?;
    check(
        !format!("{a:?}{b:?}").contains(secrets[0]),
        "password in Debug",
    )?;

    let conn_a = tenant_connection(a, "tp_dbuser_conn_a")?;
    let conn_b = tenant_connection(b, "tp_dbuser_conn_b")?;
    let me = conn_a
        .query("SELECT CURRENT_USER()")
        .scalar::<String>()
        .await;
    let me = me.map_err(err("CURRENT_USER"))?.unwrap_or_default();
    check(
        me == "u_tp_dbuser_a@%",
        &format!("A's session user is {me}"),
    )?;
    run(
        &conn_a,
        "INSERT INTO canary (id, note) VALUES (1, 'tenant-a')".into(),
    )
    .await?;
    run(
        &conn_b,
        "INSERT INTO canary (id, note) VALUES (1, 'tenant-b')".into(),
    )
    .await?;
    let own = count(
        &conn_a,
        "SELECT COUNT(*) FROM canary WHERE note = ?",
        "tenant-a",
    )
    .await?;
    check(own == 1, "A reads its own table")?;

    // The canary: A's user reads B's table and the server refuses it.
    let refused = denied(&conn_a, "SELECT note FROM tp_dbuser_b.canary", &secrets).await?;
    let select_denied = refused.contains("1142") || refused.contains("SELECT command denied");
    check(select_denied, &refused)?;
    for (conn, sql) in [
        (&conn_b, "SELECT note FROM tp_dbuser_a.canary"),
        (&conn_a, "SELECT id FROM tp_dbuser_central.tenants"),
        (&conn_a, "INSERT INTO tp_dbuser_b.canary VALUES (2, 'x')"),
        (&conn_a, "CREATE DATABASE tp_dbuser_c"),
        (&conn_a, "SELECT User FROM mysql.user"),
    ] {
        denied(conn, sql, &secrets).await?;
    }

    let rows = conn_a.query("SHOW GRANTS").select().await;
    let rows = rows.map_err(err("SHOW GRANTS"))?;
    let grants: Vec<String> = rows.iter().filter_map(|r| r.try_get(0).ok()).collect();
    check(
        grants.iter().all(|g| !g.contains("GRANT OPTION")),
        "no GRANT OPTION",
    )?;
    let all: Vec<_> = grants
        .iter()
        .filter(|g| g.contains("ALL PRIVILEGES"))
        .collect();
    let one = all.len() == 1 && all[0].contains("`tp\\_dbuser\\_a`.*");
    check(one, &format!("one grant, on A's database only: {all:?}"))?;
    let global = |g: &&String| g.contains("ON *.*") && !g.starts_with("GRANT USAGE");
    check(!grants.iter().any(|g| global(&g)), "no global privilege")?;
    for (conn, name) in [(conn_a, "tp_dbuser_conn_a"), (conn_b, "tp_dbuser_conn_b")] {
        conn.close().await;
        laravel::db::manager().remove_connection(name);
    }
    Ok(())
}

/// `tenant:drop` removes A's account and keeps B's. A create meeting an orphan account of the
/// generated name is refused and rolled back (no database, no row); the orphan is not ours.
async fn drop_and_orphan(admin: &MysqlTenantAdmin, setup: &Connection) -> Result<(), String> {
    drop_tenant(admin, "tpa", Some("tpa"))
        .await
        .map_err(|e| format!("drop tpa: {e}"))?;
    check(
        count(setup, USER_SQL, "u_tp_dbuser_a").await? == 0,
        "A's user dropped",
    )?;
    check(
        count(setup, USER_SQL, "u_tp_dbuser_b").await? == 1,
        "B's user kept",
    )?;

    let orphan = "CREATE USER 'u_tp_dbuser_c'@'localhost' ACCOUNT LOCK";
    run(setup, orphan.into()).await?;
    let c = create_tenant(
        admin,
        "tpc",
        "tpc.example.test",
        "tp_dbuser_c",
        None,
        None,
        Secret::new(""),
    );
    let text = c.await.err().map(|e| e.to_string());
    let text = text.ok_or("an orphan account was adopted")?;
    check(text.contains("already exists"), &text)?;
    let schema = "SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?";
    check(
        count(setup, schema, "tp_dbuser_c").await? == 0,
        "C's database rolled back",
    )?;
    let row = "SELECT COUNT(*) FROM tp_dbuser_central.tenants WHERE id = ?";
    check(count(setup, row, "tpc").await? == 0, "C's row rolled back")?;
    check(
        count(setup, USER_SQL, "u_tp_dbuser_c").await? == 1,
        "the orphan is left alone",
    )
}

/// MariaDB has no `CREATE USER ... IDENTIFIED BY RANDOM PASSWORD`, so `tenant:create` fails closed
/// before any `CREATE USER`. The refusal rolls the tenant back: no database, no row, no account.
async fn refused_on_mariadb(admin: &MysqlTenantAdmin, setup: &Connection) -> Result<(), String> {
    central_db(setup).await?;
    let made = create_tenant(
        admin,
        "tpa",
        "tpa.example.test",
        "tp_dbuser_a",
        None,
        None,
        Secret::new(""),
    )
    .await;
    let text = made
        .err()
        .map(|e| e.to_string())
        .ok_or("MariaDB created a tenant with a per-tenant user")?;
    check(text.contains(MARIADB_REFUSAL), &text)?;
    let schema = "SELECT COUNT(*) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?";
    check(
        count(setup, schema, "tp_dbuser_a").await? == 0,
        "no tenant database was left",
    )?;
    let row = "SELECT COUNT(*) FROM tp_dbuser_central.tenants WHERE id = ?";
    check(
        count(setup, row, "tpa").await? == 0,
        "no tenant row was left",
    )?;
    check(
        count(setup, USER_SQL, "u_tp_dbuser_a").await? == 0,
        "no database account was created",
    )
}

async fn scenario() -> Result<(), String> {
    let setup = laravel::db::connection("tp_dbuser_setup").map_err(err("setup"))?;
    let settings = settings();
    let catalog = Arc::new(ModuleCatalog::new([]).map_err(|e| e.to_string())?);
    let modules = Arc::new(ModuleMigrations::new().register(CORE, tenant_migrations));
    let seeders = Arc::new(ModuleSeeders::new());
    let backend = MysqlBackend::new(settings.clone(), catalog, modules, seeders);
    let admin = MysqlTenantAdmin::new(settings, Arc::new(backend));
    let version = setup
        .server_version()
        .await
        .map_err(err("server version"))?;
    if version.contains("MariaDB") {
        return refused_on_mariadb(&admin, &setup).await;
    }
    let tenants = create_two(&admin, &setup).await?;
    canary(&tenants[0], &tenants[1]).await?;
    drop_and_orphan(&admin, &setup).await
}

#[laravel::test(app = live_app)]
#[ignore = "needs live MySQL 8: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn tenant_a_user_cannot_read_tenant_b_and_drop_removes_it() {
    reset().await;
    let outcome = scenario().await;
    reset().await;
    outcome.unwrap();
}
