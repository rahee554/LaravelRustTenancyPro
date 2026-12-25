//! Provisioning as a non-superuser admin (`LOGIN CREATEDB CREATEROLE`), the setup ADR-0010
//! recommends, made in the throw-away server by the canary.
//!
//! 1. The admin creates `tp_pg_ns_a` (from `template0`) and its role; the role writes its own
//!    table and is refused `CREATE` in `public` and temporary tables.
//! 2. Security verification D1: on PostgreSQL 14 and older `public` belongs to the bootstrap
//!    superuser and `PUBLIC` may create there, so this admin's `REVOKE CREATE ... FROM PUBLIC` is
//!    only a warning. On 15 and later the canary rebuilds that state on `tp_pg_ns_b` (as the
//!    superuser: `public` owned by it, `CREATE` granted to `PUBLIC`); on 14 and older it is the
//!    default, and step 1 is skipped because it must fail the same way. The create must fail
//!    closed, naming the privilege, with the new role dropped again.

use laravel::db::Connection;
use laravel_rust_tenancy_pro::postgres::{PgRoleSettings, PostgresDatabaseManager};

use super::secrets::{clean, random_password, run_holding, safe};
use super::support::{
    ADMIN, DB_NS_A, DB_NS_B, NS_ADMIN, PREFIX, ROLE_NS_A, ROLE_NS_B, Server, check, close,
    connection, holds, number, refused, register, report, run, tenant_connection,
};

const DENIED: &[&str] = &["42501"];

/// The admin's connections, closed and removed at the end.
const NS_SERVER: &str = "tp_pg_ns";
const NS_ON_A: &str = "tp_pg_ns_on_a";
const NS_ON_B: &str = "tp_pg_ns_on_b";
const SU_ON_B: &str = "tp_pg_su_on_ns_b";

pub async fn non_superuser_admin(server: &Server) -> Result<(), String> {
    let password = random_password();
    let admin = connection(ADMIN)?;
    let make = format!(
        "CREATE ROLE \"{NS_ADMIN}\" WITH LOGIN NOSUPERUSER CREATEDB CREATEROLE PASSWORD '{password}'"
    );
    run_holding(&admin, make, &password, "create the non-superuser admin").await?;
    let is_super =
        format!("SELECT COUNT(*) FROM pg_roles WHERE rolname = '{NS_ADMIN}' AND rolsuper");
    check(
        number(&admin, &is_super).await? == 0,
        "the admin is not a superuser",
    )?;

    let url = |db: &str| server.url_as(NS_ADMIN, &password, db);
    let ns = register(NS_SERVER, url(&server.database))?;
    let outcome = steps(server, &ns, &url, &password).await;
    for name in [NS_ON_A, NS_ON_B, SU_ON_B, NS_SERVER] {
        if let Ok(conn) = connection(name) {
            close(conn, name).await;
        }
    }
    outcome
}

async fn steps(
    server: &Server,
    ns: &Connection,
    url: &dyn Fn(&str) -> String,
    password: &str,
) -> Result<(), String> {
    let secrets = [password, server.password.as_str()];
    let manager = PostgresDatabaseManager::new(ns.clone(), PREFIX)
        .map_err(|e| safe("manager as the non-superuser", e.to_string(), &secrets))?;
    let version = "SELECT current_setting('server_version_num')::bigint";
    let version = number(ns, version).await?;
    if version >= 150_000 {
        confined(server, &manager, url, &secrets).await?;
    }

    // 2. The PostgreSQL 14 state: the create must fail closed and drop the role again.
    manager
        .create(DB_NS_B)
        .await
        .map_err(|e| safe("create tp_pg_ns_b", e.to_string(), &secrets))?;
    if version >= 150_000 {
        let su_b = register(SU_ON_B, server.url_for(DB_NS_B))?;
        run(&su_b, "ALTER SCHEMA public OWNER TO CURRENT_USER").await?;
        run(&su_b, "GRANT CREATE ON SCHEMA public TO PUBLIC").await?;
    }
    let ns_b = register(NS_ON_B, url(DB_NS_B))?;
    let made = manager
        .create_tenant_role(DB_NS_B, &ns_b, &PgRoleSettings::default())
        .await;
    let text = made
        .err()
        .map(|e| e.to_string())
        .ok_or("the create succeeded although the role could still create in public")?;
    let text = clean("the fail-closed refusal", text, &secrets)?;
    check(
        text.contains("still holds CREATE on its schema") && text.contains("dropped again"),
        &text,
    )?;
    let count = format!("SELECT COUNT(*) FROM pg_roles WHERE rolname = '{ROLE_NS_B}'");
    check(
        number(ns, &count).await? == 0,
        "the refused role was dropped",
    )?;
    let still = format!("has_schema_privilege('{NS_ADMIN}', 'public', 'CREATE')");
    check(
        holds(&ns_b, &still).await?,
        "precondition: the admin's REVOKE was a no-op (PUBLIC still creates in public)",
    )?;
    report(&format!(
        "non-superuser admin, PostgreSQL 14 state ({}): the create failed closed",
        if version >= 150_000 {
            "rebuilt"
        } else {
            "native"
        }
    ));
    Ok(())
}

/// Step 1 (PostgreSQL 15 and later): provisioning succeeds and the role is confined.
async fn confined(
    server: &Server,
    manager: &PostgresDatabaseManager,
    url: &dyn Fn(&str) -> String,
    secrets: &[&str],
) -> Result<(), String> {
    let settings = PgRoleSettings::default();
    manager
        .create(DB_NS_A)
        .await
        .map_err(|e| safe("create tp_pg_ns_a", e.to_string(), secrets))?;
    let ns_a = register(NS_ON_A, url(DB_NS_A))?;
    run(
        &ns_a,
        "CREATE TABLE canary (id integer PRIMARY KEY, note text NOT NULL)",
    )
    .await?;
    let role = manager
        .create_tenant_role(DB_NS_A, &ns_a, &settings)
        .await
        .map_err(|e| safe("the non-superuser's create", e.to_string(), secrets))?;
    check(role.role.as_str() == ROLE_NS_A, "the generated role name")?;
    let mut all = secrets.to_vec();
    all.push(role.password.expose());
    let conn = tenant_connection(server, &role, DB_NS_A, "tp_pg_conn_ns_a")?;
    run(&conn, "INSERT INTO canary (id, note) VALUES (1, 'ns-a')").await?;
    for sql in [
        "CREATE TABLE public.tp_pg_intruder (id integer)",
        "CREATE TEMPORARY TABLE tp_pg_intruder (id integer)",
    ] {
        refused(&conn, sql, DENIED, &all).await?;
    }
    close(conn, "tp_pg_conn_ns_a").await;
    for privilege in [
        format!("has_schema_privilege('{ROLE_NS_A}', 'public', 'CREATE')"),
        format!("has_database_privilege('{ROLE_NS_A}', '{DB_NS_A}', 'TEMPORARY')"),
    ] {
        check(
            !holds(&ns_a, &privilege).await?,
            &format!("granted: {privilege}"),
        )?;
    }
    report("non-superuser admin: provisioning tp_pg_ns_a succeeded and the role is confined");
    Ok(())
}
