//! PG-LIVE-001: live PostgreSQL isolation canary for per-tenant roles (ADR-0010).
//!
//! Two tenant databases are made by `PostgresDatabaseManager::create` and given their own login
//! roles by `create_tenant_role`. Tenant A's connection, built by the same
//! `PostgresConnectionSettings::connection_config` the middleware uses, reads and writes its own
//! table; the server refuses it tenant B's database, DDL, temporary tables, `CREATE DATABASE`,
//! `CREATE ROLE`, `SET ROLE` to B and `pg_authid`, each with the server's own SQLSTATE (42501).
//! The catalog then confirms the role's attributes and grants. `drop_tenant_role` removes only A's
//! role, and a create that meets an existing role of the generated name refuses it and leaves it
//! as it was. Tenant A is refused a central database closed to `PUBLIC` as ADR-0010 tells operators
//! to close it (`postgres_canary/central.rs`). The whole provisioning is then repeated by a
//! non-superuser `CREATEDB CREATEROLE` admin made in the throw-away server, including a rebuilt
//! PostgreSQL 14 `public` schema where the create must fail closed (`postgres_canary/nonsuper.rs`).
//! Steps: `postgres_canary/isolation.rs` and `postgres_canary/lifecycle.rs`; helpers and the
//! scratch object list: `postgres_canary/support.rs`; password handling:
//! `postgres_canary/secrets.rs`.
//!
//! The live test is `#[ignore]`d. It needs a disposable PostgreSQL 13+ server and a superuser
//! login (it makes the non-superuser admin itself), given as
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres?sslmode=disable`:
//!
//! `cargo test --features postgres --test postgres_canary -- --ignored --test-threads=1`
//!
//! Without the variable it writes a `SKIPPED` line to stderr and returns; it does not panic. The
//! URL and every password are never printed. Scratch objects are only `tp_pg_*` databases, the
//! roles generated for them (`tr_tp_pg_*`), `tp_pg_intruder` and `tp_pg_admin_ns`, dropped before
//! and after the run.

#![cfg(feature = "postgres")]

#[path = "postgres_canary/central.rs"]
mod central;
#[path = "postgres_canary/isolation.rs"]
mod isolation;
#[path = "postgres_canary/lifecycle.rs"]
mod lifecycle;
#[path = "postgres_canary/nonsuper.rs"]
mod nonsuper;
#[path = "postgres_canary/secrets.rs"]
mod secrets;
#[path = "postgres_canary/support.rs"]
mod support;

use laravel::config::database::SslMode;
use laravel_rust_tenancy_pro::postgres::{
    PgRoleSettings, PostgresDatabaseManager, ProvisionedRole,
};

use secrets::safe;
use support::{
    ADMIN, DB_A, DB_B, PREFIX, Server, admin_on, connection, live_app, reset, run, skip, url,
};

/// Creates A's and B's databases, a `canary` table and a `seq_before` table with a `serial` key
/// in each (owned by the admin, as tenant migrations would make them), then each database's role.
async fn provision(
    server: &Server,
    manager: &PostgresDatabaseManager,
) -> Result<Vec<ProvisionedRole>, String> {
    let settings = PgRoleSettings::default();
    let secrets = [server.password.as_str()];
    let mut roles = Vec::new();
    for db in [DB_A, DB_B] {
        manager
            .create(db)
            .await
            .map_err(|e| safe(&format!("create {db}"), e.to_string(), &secrets))?;
        let admin_db = connection(&admin_on(db))?;
        for table in [
            "CREATE TABLE canary (id integer PRIMARY KEY, note text NOT NULL)",
            "CREATE TABLE seq_before (id serial PRIMARY KEY, note text NOT NULL)",
        ] {
            run(&admin_db, table).await?;
        }
        let what = format!("create the role of {db}");
        let role = manager
            .create_tenant_role(db, &admin_db, &settings)
            .await
            .map_err(|e| safe(&what, e.to_string(), &secrets))?;
        roles.push(role);
    }
    Ok(roles)
}

async fn scenario(server: &Server) -> Result<(), String> {
    let manager = PostgresDatabaseManager::from_connection(ADMIN, PREFIX)
        .map_err(|e| format!("manager: {e}"))?;
    let roles = provision(server, &manager).await?;
    let (a, b) = (&roles[0], &roles[1]);
    isolation::canary(server, a, b).await?;
    let secrets = [
        a.password.expose(),
        b.password.expose(),
        server.password.as_str(),
    ];
    central::central_refused(server, a, &secrets).await?;
    lifecycle::lifecycle(server, &manager, a, b).await?;
    nonsuper::non_superuser_admin(server).await
}

#[laravel::test(app = live_app)]
#[ignore = "needs a live PostgreSQL 13+ server: set TENANCY_PG_URL"]
async fn tenant_a_role_is_refused_tenant_b_and_drop_removes_only_a() {
    let Some(url) = url() else {
        skip("tenant_a_role_is_refused_tenant_b_and_drop_removes_only_a");
        return;
    };
    // A malformed URL is a failure, not a skip. The message never repeats the URL.
    let server = Server::parse(&url).unwrap_or_else(|e| panic!("{e}"));
    reset().await;
    let outcome = scenario(&server).await;
    reset().await;
    if let Err(e) = outcome {
        panic!("{e}");
    }
}

/// Runs without a server. Reports the skip when the variable is unset, and checks the URL
/// handling the live test relies on: the database is swapped and the query kept, the TLS mode is
/// read, and a refused URL's error does not repeat its password.
#[test]
fn live_canary_gate_and_url_handling() {
    if url().is_none() {
        skip("postgres_canary (run it with -- --ignored once the variable is set)");
    }
    let url = "postgres://admin:pw%2Fx@127.0.0.1:5433/postgres?sslmode=disable";
    let server = Server::parse(url).unwrap();
    assert_eq!(
        server.url_for(DB_A),
        "postgres://admin:pw%2Fx@127.0.0.1:5433/tp_pg_a?sslmode=disable"
    );
    assert_eq!(server.endpoint, "127.0.0.1:5433");
    assert!(server.ssl_mode == SslMode::Disable);
    assert_eq!(server.password, "pw%2Fx");
    assert_eq!(server.database, "postgres");
    assert_eq!(
        server.url_as("tp_pg_admin_ns", "abc123", DB_A),
        "postgres://tp_pg_admin_ns:abc123@127.0.0.1:5433/tp_pg_a?sslmode=disable"
    );
    let plain = Server::parse("postgresql://admin:pw@db/postgres").unwrap();
    assert_eq!(plain.url_for(DB_B), "postgresql://admin:pw@db/tp_pg_b");
    assert!(plain.ssl_mode == SslMode::Prefer);
    for bad in [
        "mysql://admin:hunter2secret@db/postgres",
        "postgres://admin:hunter2secret@db",
        "postgres://db/postgres",
    ] {
        let error = Server::parse(bad).err().unwrap();
        assert!(!error.contains("hunter2secret"), "{error}");
    }
}
