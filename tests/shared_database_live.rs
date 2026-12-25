//! Live shared-database mode (PARITY-SINGLE-DB-001, ADR-0014) on a real PostgreSQL server.
//!
//! Two tenants share the table `orders`. Each reads, writes and guesses the ids of the other one,
//! also on a reused connection and after a failed statement; raw SQL without a tenant sees no row.
//!
//! ```text
//! TENANCY_PG_URL=postgres://user:password@127.0.0.1:5433/postgres \
//!   cargo test --features postgres --test shared_database_live -- --ignored
//! ```
//!
//! Needs a superuser URL of a scratch server, never one with real data. The database
//! `tp_pg_shared` and the roles `tp_pg_shared_app` and `tp_pg_shared_definer` are dropped by name before and after.
#![cfg(feature = "postgres")]

#[allow(dead_code)]
#[path = "postgres_canary/secrets.rs"]
mod secrets;
#[path = "shared_database/setup.rs"]
mod setup;
#[allow(dead_code)]
#[path = "postgres_canary/support.rs"]
mod support;

use laravel::Application;
use laravel::db::{self, Connection};
use laravel::testing::MakesHttpRequests;
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::shared_database::{SharedDatabase, SharedDatabaseError};

use setup::{
    COUNT, DB, DEFINER, DENIED, LOGIN, OWNER, TITLES, app, context, list, reset, set_up, shared_on,
};
use support::{ADMIN, Server, check, connection, err, number, refused, run, text};

/// Runs one statement for a tenant and says how many rows it changed.
async fn change(shared: &SharedDatabase, scope: &TenantScope, sql: &str) -> Result<u64, String> {
    let sql = db::AssertSqlSafe(sql.to_owned());
    shared
        .run(scope, async |tx| {
            Ok(tx.query(sql).statement().await?.rows_affected())
        })
        .await
        .map_err(err("change"))
}

/// The server must refuse `sql` for the tenant. The transaction is rolled back.
async fn denied(shared: &SharedDatabase, scope: &TenantScope, sql: &str) -> Result<(), String> {
    let conn = connection(DB)?;
    let seen = shared
        .run(scope, async |_tx| {
            let seen = refused(&conn, sql, DENIED, &[]).await;
            Err::<(), _>(laravel::Error::msg(seen.unwrap_or_else(|text| text)))
        })
        .await;
    let seen = seen.expect_err("always an error").to_string();
    check(seen == DENIED[0], &format!("{sql}: {seen}"))
}

/// All rows a tenant can read, through the default connection as a model would.
async fn titles(shared: &SharedDatabase, scope: &TenantScope) -> Result<String, String> {
    shared
        .run(scope, async |_tx| list().await)
        .await
        .map_err(err("titles"))
}

/// Raw SQL without a tenant, on the connection the tenants use: no row, no write.
async fn nothing_without_a_tenant(raw: &Connection) -> Result<(), String> {
    check(number(raw, COUNT).await? == 0, "a row without a tenant")?;
    refused(
        raw,
        "INSERT INTO orders (tenant_id, title) VALUES ('acme', 'x')",
        DENIED,
        &[],
    )
    .await?;
    refused(raw, "INSERT INTO orders (title) VALUES ('x')", DENIED, &[]).await?;
    for sql in ["UPDATE orders SET title = 'x'", "DELETE FROM orders"] {
        let done = raw.query(sql).statement().await.map_err(err(sql))?;
        check(done.rows_affected() == 0, sql)?;
    }
    Ok(())
}

async fn scenario(app: &Application, owner: &Connection) -> Result<(), String> {
    let (acme_ctx, beta_ctx) = (context("acme").await, context("beta").await);
    let acme = &TenantScope::of(&acme_ctx).map_err(|e| e.to_string())?;
    let beta = &TenantScope::of(&beta_ctx).map_err(|e| e.to_string())?;
    let shared = &shared_on(DB);
    let raw = &connection(DB)?;
    let pid = number(raw, "SELECT pg_backend_pid()::bigint").await?;

    // Reads and writes.
    change(
        shared,
        acme,
        "INSERT INTO orders (title) VALUES ('a1'), ('a2')",
    )
    .await?;
    change(shared, beta, "INSERT INTO orders (title) VALUES ('b1')").await?;
    assert_eq!(titles(shared, acme).await?, "a1,a2");
    assert_eq!(titles(shared, beta).await?, "b1");
    let same = number(raw, "SELECT pg_backend_pid()::bigint").await?;
    assert_eq!(same, pid, "all of it ran on one reused connection");
    nothing_without_a_tenant(raw).await?;

    // Beta guesses every id of acme.
    for id in 1..=2 {
        for sql in [
            format!("UPDATE orders SET title = 'stolen' WHERE id = {id}"),
            format!("DELETE FROM orders WHERE id = {id} AND tenant_id = 'acme'"),
        ] {
            assert_eq!(change(shared, beta, &sql).await?, 0, "{sql}");
        }
    }
    for sql in [
        "INSERT INTO orders (tenant_id, title) VALUES ('acme', 'x')",
        "UPDATE orders SET tenant_id = 'acme'",
        "TRUNCATE orders",
        "ALTER TABLE orders DISABLE ROW LEVEL SECURITY",
        "CREATE TEMPORARY TABLE kept (id int)",
        "SELECT last_value FROM orders_id_seq",
    ] {
        denied(shared, beta, sql).await?;
    }
    assert_eq!(text(owner, TITLES).await?, "a1,a2,b1");

    // An error in a transaction: nothing is kept, and the next user of the connection is safe.
    let failed = change(shared, acme, "INSERT INTO orders (title) VALUES (NULL)").await;
    assert!(failed.is_err());
    nothing_without_a_tenant(raw).await?;
    let hidden = shared
        .run(acme, async |tx| {
            tx.query("INSERT INTO orders (title) VALUES ('half')")
                .statement()
                .await?;
            let _ = tx.query("SELECT 1 / 0").statement().await;
            Ok(())
        })
        .await;
    assert!(hidden.is_err(), "a swallowed error does not commit");
    assert_eq!(titles(shared, beta).await?, "b1");
    assert_eq!(titles(shared, acme).await?, "a1,a2");

    // Inside a run: the same tenant is a savepoint, another tenant is refused.
    let nested = shared
        .run(acme, async |_tx| {
            let inner = shared.run(acme, async |tx| {
                tx.query("INSERT INTO orders (title) VALUES ('gone')")
                    .statement()
                    .await?;
                Err::<(), _>(laravel::Error::msg("undo the inner one"))
            });
            assert!(inner.await.is_err());
            list().await
        })
        .await;
    assert_eq!(nested.map_err(err("nested"))?, "a1,a2");
    let other = shared
        .run(acme, async |_tx| {
            shared.run(beta, async |_tx| list().await).await
        })
        .await
        .expect_err("another tenant inside a transaction");
    assert_eq!(
        other.downcast_ref::<SharedDatabaseError>(),
        Some(&SharedDatabaseError::OtherTenant)
    );
    nothing_without_a_tenant(raw).await?;

    requests(app).await;
    assert_eq!(text(owner, TITLES).await?, "a1,a2,b1,http");
    unsafe_databases(shared, acme, owner).await
}

/// Whole requests: every query of the handler is the tenant's, and a 500 keeps nothing.
async fn requests(app: &Application) {
    for (path, tenant, status, body) in [
        ("/add", "acme", 200, "a1,a2,http"),
        ("/list", "beta", 200, "b1"),
        ("/fail", "beta", 500, ""),
        ("/list", "beta", 200, "b1"),
        ("/list", "acme", 200, "a1,a2,http"),
        ("/list", "nobody", 200, ""),
    ] {
        let response = app.get(path).header("x-tenant", tenant).await;
        response.assert_status(status);
        if status == 200 {
            assert_eq!(response.text(), body, "{path} {tenant}");
        }
    }
    app.get("/list").await.assert_status(404);
}

/// A database or login that would show rows without a tenant is refused before any work.
async fn unsafe_databases(
    shared: &SharedDatabase,
    acme: &TenantScope,
    owner: &Connection,
) -> Result<(), String> {
    let superuser = shared_on(OWNER).run(acme, async |_tx| list().await).await;
    let refused = superuser.expect_err("a superuser login");
    let kind = refused.downcast_ref::<SharedDatabaseError>();
    assert!(matches!(kind, Some(SharedDatabaseError::NotProtected(_))));

    // The login gets the power after the first check of the process: still refused.
    run(owner, &format!("ALTER ROLE {LOGIN} BYPASSRLS")).await?;
    let refused = shared.run(acme, async |_tx| list().await).await;
    run(owner, &format!("ALTER ROLE {LOGIN} NOBYPASSRLS")).await?;
    let refused = refused.expect_err("a login that bypasses row security");
    assert_eq!(
        refused.downcast_ref::<SharedDatabaseError>(),
        Some(&SharedDatabaseError::BypassLogin)
    );

    // A table somebody forgot to protect.
    run(owner, "CREATE TABLE loose (id int)").await?;
    run(owner, &format!("GRANT SELECT ON loose TO {LOGIN}")).await?;
    let refused = shared_on(DB).run(acme, async |_tx| list().await).await;
    let refused = refused.expect_err("an unprotected table").to_string();
    check(refused.contains("public.loose"), &refused)?;
    let allowed = shared_on(DB).with_common_table("public.loose");
    assert_eq!(titles(&allowed, acme).await?, "a1,a2,http");
    // Being common does not cover writes.
    run(owner, &format!("GRANT INSERT ON loose TO {LOGIN}")).await?;
    let problems = allowed.problems().await.map_err(err("problems"))?;
    assert_eq!(problems.len(), 1, "{problems:?}");
    run(owner, "DROP TABLE loose").await?;

    // A function with the rights of an ordinary owner, open to PUBLIC by default.
    run(owner, &format!("CREATE ROLE {DEFINER} NOLOGIN")).await?;
    let create =
        "CREATE FUNCTION peek() RETURNS bigint LANGUAGE sql SECURITY DEFINER AS 'SELECT 1::bigint'";
    run(owner, create).await?;
    run(owner, &format!("ALTER FUNCTION peek() OWNER TO {DEFINER}")).await?;
    let refused = shared_on(DB).run(acme, async |_tx| list().await).await;
    let refused = refused.expect_err("a definer function").to_string();
    check(refused.contains("peek()"), &refused)?;
    run(owner, "REVOKE EXECUTE ON FUNCTION peek() FROM PUBLIC").await?;
    assert_eq!(titles(&shared_on(DB), acme).await?, "a1,a2,http");
    run(
        owner,
        &format!("GRANT EXECUTE ON FUNCTION peek() TO {LOGIN}"),
    )
    .await?;
    let problems = shared_on(DB).problems().await.map_err(err("problems"))?;
    assert_eq!(problems.len(), 1, "{problems:?}");
    Ok(())
}

#[laravel::test(app = app)]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn tenants_in_one_database_never_see_each_other(app: Application) {
    let Some(url) = support::url() else {
        support::skip("tenants_in_one_database_never_see_each_other");
        return;
    };
    let server = Server::parse(&url).unwrap_or_else(|e| panic!("{e}"));
    let admin = connection(ADMIN).unwrap();
    reset(&admin).await;
    let outcome = match set_up(&server, &admin).await {
        Ok(()) => match connection(OWNER) {
            Ok(owner) => scenario(&app, &owner).await,
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    reset(&admin).await;
    if let Err(error) = outcome {
        panic!("{error}");
    }
}
