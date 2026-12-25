//! The steps of `postgres_admin_live.rs`. A tenant called `name` has the id `name`, the domain
//! `name.example.test` and the database `tp_pa_t_name`.

use laravel_rust_tenancy_pro::ops::admin::{
    AdminError, NewTenant, TenantAdmin, create_tenant, drop_tenant,
};
use laravel_rust_tenancy_pro::postgres::{PgRole, ProvisionedRole};
use laravel_rust_tenancy_pro::secret::Secret;
use laravel_rust_tenancy_pro::{DatabaseName, Domain, TenantId};

use crate::app::{CENTRAL, CENTRAL_DB, PREFIX, SETUP, admin};
use crate::security;
use crate::support::{
    Server, check, close, connection, number, refused, run, tenant_connection, text,
};

/// Not allowed: the privilege is missing, or the login itself is refused.
const DENIED: [&str; 3] = ["42501", "28000", "28P01"];

pub fn database(name: &str) -> String {
    format!("{PREFIX}{name}")
}

pub fn wanted(name: &str) -> Result<NewTenant, String> {
    Ok(NewTenant {
        id: TenantId::new(name).map_err(|e| e.to_string())?,
        domain: Domain::parse(&format!("{name}.example.test")).map_err(|e| e.to_string())?,
        database: DatabaseName::new(database(name)).map_err(|e| e.to_string())?,
        host: None,
        username: None,
        password: Secret::new(""),
    })
}

async fn create_named(
    admin: &dyn TenantAdmin,
    id: &str,
    database: &str,
) -> Result<TenantId, AdminError> {
    let domain = format!("{id}.example.test");
    create_tenant(admin, id, &domain, database, None, None, Secret::new("")).await
}

pub async fn create(admin: &dyn TenantAdmin, name: &str) -> Result<(), String> {
    create_named(admin, name, &database(name))
        .await
        .map(|_| ())
        .map_err(|e| format!("create {name}: {e}"))
}

pub async fn drop_named(admin: &dyn TenantAdmin, name: &str) -> Result<(), String> {
    drop_tenant(admin, name, Some(name))
        .await
        .map(|_| ())
        .map_err(|e| format!("drop {name}: {e}"))
}

async fn count(sql: String) -> Result<i64, String> {
    number(&connection(SETUP)?, &sql).await
}

pub async fn databases(name: &str) -> Result<i64, String> {
    let db = database(name);
    count(format!(
        "SELECT count(*) FROM pg_database WHERE datname = '{db}'"
    ))
    .await
}

pub async fn roles(name: &str) -> Result<i64, String> {
    let db = database(name);
    count(format!(
        "SELECT count(*) FROM pg_roles WHERE rolname IN ('tr_{db}', 'tq_{db}')"
    ))
    .await
}

pub async fn rows(name: &str) -> Result<i64, String> {
    let central = connection(CENTRAL)?;
    number(
        &central,
        &format!("SELECT count(*) FROM tenants WHERE id = '{name}'"),
    )
    .await
}

/// The login stored for the tenant.
pub async fn stored(name: &str) -> Result<ProvisionedRole, String> {
    let central = connection(CENTRAL)?;
    let of = |column: &str| format!("SELECT {column}::text FROM tenants WHERE id = '{name}'");
    let user = text(&central, &of("db_username")).await?;
    let password = text(&central, &of("db_password")).await?;
    Ok(ProvisionedRole {
        role: PgRole::new(user).map_err(|e| e.to_string())?,
        password: Secret::new(password),
    })
}

/// Runs `sql` as `role` on the tenant database `name`; `Some(codes)` when it must be refused.
pub async fn as_role(
    server: &Server,
    role: &ProvisionedRole,
    db: &str,
    sql: &str,
    must_refuse: bool,
) -> Result<(), String> {
    let link = "tp_pa_tenant";
    let conn = tenant_connection(server, role, db, link)?;
    let out = if must_refuse {
        refused(&conn, sql, &DENIED, &[role.password.expose()])
            .await
            .map(|_| ())
    } else {
        run(&conn, sql).await
    };
    close(conn, link).await;
    out
}

pub async fn all(server: &Server, limited: bool) -> Result<(), String> {
    let admin = admin().await?;
    let admin = &*admin;
    open_central_is_refused(admin).await?;
    security::open_admin_schema_is_refused(admin).await?;
    isolation(server, admin).await?;
    restarts(server, admin).await?;
    crash_window(admin).await?;
    security::half_sealed(admin, limited).await?;
    security::another_installation(server, admin).await?;
    taken_names(admin).await?;
    hostile_names(admin).await?;
    drops(server, admin).await
}

/// A central database open to `PUBLIC` fails the create, which leaves nothing behind.
async fn open_central_is_refused(admin: &dyn TenantAdmin) -> Result<(), String> {
    check(
        create(admin, "a").await.is_err(),
        "created although the central database is open",
    )?;
    let left = databases("a").await? + roles("a").await? + rows("a").await?;
    check(left == 0, "the failed create left something behind")?;
    let revoke = format!("REVOKE CONNECT, TEMPORARY ON DATABASE {CENTRAL_DB} FROM PUBLIC");
    run(&connection(SETUP)?, &revoke).await
}

async fn isolation(server: &Server, admin: &dyn TenantAdmin) -> Result<(), String> {
    create(admin, "a").await?;
    create(admin, "b").await?;
    let (a, b) = (stored("a").await?, stored("b").await?);
    let write = "INSERT INTO canary (id, note) VALUES (1, 'own')";
    as_role(server, &a, &database("a"), write, false).await?;
    as_role(server, &b, &database("b"), write, false).await?;
    as_role(server, &a, &database("b"), "SELECT 1", true).await?;
    as_role(server, &b, &database("a"), "SELECT 1", true).await?;
    as_role(server, &a, CENTRAL_DB, "SELECT 1", true).await?;
    as_role(
        server,
        &a,
        &database("a"),
        "CREATE TABLE more (id int)",
        true,
    )
    .await
}

/// A create stopped after each step is finished by running the same command again.
async fn restarts(server: &Server, admin: &dyn TenantAdmin) -> Result<(), String> {
    let step = |e: laravel_rust_tenancy_pro::backend::BackendError| e.to_string();
    let mut placeholder = String::new();
    for (name, done) in [("r1", 1), ("r2", 2), ("r3", 3)] {
        let new = wanted(name)?;
        admin.reserve(&new).await.map_err(step)?;
        if done >= 2 {
            admin.create_database(&new).await.map_err(step)?;
        }
        if done >= 3 {
            admin.migrate_database(&new).await.map_err(step)?;
        }
        if done >= 3 {
            placeholder = security::password_of(name).await?;
        }
        create(admin, name).await?;
        check(roles(name).await? == 1, "one role after a resumed create")?;
    }
    // Stopped after CREATE ROLE, before the row was finished: the role is made again.
    let old = stored("r3").await?;
    security::unfinish("r3", &placeholder).await?;
    create(admin, "r3").await?;
    let new = stored("r3").await?;
    as_role(server, &new, &database("r3"), "SELECT 1", false).await?;
    as_role(server, &old, &database("r3"), "SELECT 1", true).await
}

/// Stopped between `CREATE DATABASE` and its mark: neither create nor drop touches the database.
async fn crash_window(admin: &dyn TenantAdmin) -> Result<(), String> {
    let new = wanted("crash")?;
    admin.reserve(&new).await.map_err(|e| e.to_string())?;
    let setup = connection(SETUP)?;
    run(&setup, &format!("CREATE DATABASE {}", database("crash"))).await?;
    check(
        create(admin, "crash").await.is_err(),
        "adopted an unmarked database",
    )?;
    check(
        drop_named(admin, "crash").await.is_err(),
        "dropped an unmarked database",
    )?;
    check(
        databases("crash").await? == 1,
        "the unmarked database is gone",
    )?;
    run(&setup, &format!("DROP DATABASE {}", database("crash"))).await?;
    create(admin, "crash").await
}

async fn taken_names(admin: &dyn TenantAdmin) -> Result<(), String> {
    let setup = connection(SETUP)?;
    let db = database("taken");
    run(&setup, &format!("CREATE ROLE tr_{db} NOLOGIN")).await?;
    check(create(admin, "taken").await.is_err(), "took over a role")?;
    check(
        roles("taken").await? == 1 && databases("taken").await? == 0 && rows("taken").await? == 0,
        "the refused create changed something",
    )?;
    run(&setup, &format!("DROP ROLE tr_{db}")).await?;
    run(&setup, &format!("CREATE DATABASE {db}")).await?;
    check(
        create(admin, "taken").await.is_err(),
        "took over a database",
    )?;
    check(
        databases("taken").await? == 1 && roles("taken").await? == 0 && rows("taken").await? == 0,
        "the refused create changed something",
    )?;
    run(&setup, &format!("DROP DATABASE {db}")).await
}

async fn hostile_names(admin: &dyn TenantAdmin) -> Result<(), String> {
    let before = count("SELECT count(*) FROM pg_database".to_owned()).await?;
    let quote = format!("{PREFIX}x\"; DROP DATABASE {CENTRAL_DB}; --");
    let long = format!("{PREFIX}{}", "x".repeat(70));
    for db in [
        quote.as_str(),
        long.as_str(),
        "postgres",
        "template1",
        CENTRAL_DB,
        "other_prefix",
        PREFIX,
        "tp_pa_t_x'--",
    ] {
        let made = create_named(admin, "evil", db).await;
        check(made.is_err(), &format!("accepted the database name {db}"))?;
    }
    for id in ["x'; DROP TABLE tenants; --", "a\"b", ""] {
        let made = create_named(admin, id, &database("a")).await;
        check(made.is_err(), &format!("accepted the tenant id {id}"))?;
    }
    check(rows("evil").await? == 0, "a refused create left a row")?;
    let after = count("SELECT count(*) FROM pg_database".to_owned()).await?;
    check(before == after, "a refused create changed the databases")
}

async fn drops(server: &Server, admin: &dyn TenantAdmin) -> Result<(), String> {
    // A session of the tenant is open while it is dropped.
    let a = stored("a").await?;
    let session = tenant_connection(server, &a, &database("a"), "tp_pa_open")?;
    run(&session, "SELECT 1").await?;
    let dropped = drop_named(admin, "a").await;
    close(session, "tp_pa_open").await;
    dropped?;
    let left = databases("a").await? + roles("a").await? + rows("a").await?;
    check(left == 0, "tenant a is not completely gone")?;
    let b = stored("b").await?;
    as_role(server, &b, &database("b"), "SELECT 1", false).await?;
    // A drop that stopped after DROP DATABASE is finished by the same command.
    let by_hand = format!("DROP DATABASE {} WITH (FORCE)", database("b"));
    run(&connection(SETUP)?, &by_hand).await?;
    drop_named(admin, "b").await?;
    let left = roles("b").await? + rows("b").await?;
    check(left == 0, "tenant b is not completely gone")?;
    for name in ["r1", "r2", "r3", "crash"] {
        drop_named(admin, name).await?;
    }
    Ok(())
}
