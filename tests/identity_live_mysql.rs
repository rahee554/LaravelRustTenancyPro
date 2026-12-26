//! Live MySQL 8 or MariaDB: the mark of `TENANCY_PRO_DATABASE_IDENTITY` through create, requests,
//! commands, migrate-fresh and drop.
//!
//! Needs `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` (an account that may
//! create databases), a throw-away server, and
//! `cargo test --features mysql --test identity_live_mysql -- --ignored --test-threads=1`.
//! It makes and drops the databases `tp_ident_central`, `tp_ident_acme` and `tp_ident_beta`.

#![cfg(feature = "mysql")]

#[path = "identity_live/mysql_app.rs"]
mod mysql_app;

use mysql_app::{URL, app, fails, page, passes, prepare, sql, value};

const CENTRAL: &str = "tp_ident_central";
const TENANTS: [&str; 2] = ["acme", "beta"];

async fn clean(app: &laravel::Application) {
    for name in ["tp_ident_acme", "tp_ident_beta", CENTRAL] {
        sql(app, format!("DROP DATABASE IF EXISTS {name}")).await;
    }
}

async fn mark(app: &laravel::Application, tenant: &str) -> Option<String> {
    let query = format!("SELECT tenant_id FROM tp_ident_{tenant}.tenancy_identity WHERE id = 1");
    value(app, query).await
}

#[laravel::test]
#[ignore = "needs live MySQL: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn a_tenant_uses_only_the_database_that_is_marked_as_its_own() {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let on = app(&url, CENTRAL, "true");
    let off = app(&url, CENTRAL, "false");
    clean(&on).await;
    prepare(&on, CENTRAL).await;
    for id in TENANTS {
        let create =
            format!("tenant:create {id} --domain={id}.example.com --database=tp_ident_{id}");
        passes(&off, &create).await;
        assert_eq!(mark(&on, id).await.as_deref(), Some(id));
    }
    for command in [
        "tenant:migrate --domain=acme.example.com",
        "tenant:activate acme",
    ] {
        passes(&on, command).await;
    }
    let served = (200, "tp_ident_acme".to_owned());
    assert_eq!(page(&on, "/database").await, served);

    // The central record of acme names beta's database.
    sql(
        &on,
        format!("DELETE FROM {CENTRAL}.tenants WHERE id = 'beta'"),
    )
    .await;
    let point = |to: &str| {
        format!("UPDATE {CENTRAL}.tenants SET `database` = 'tp_ident_{to}' WHERE id = 'acme'")
    };
    sql(&on, point("beta")).await;
    let again = app(&url, CENTRAL, "true");
    let (status, text) = page(&again, "/database").await;
    assert!(status == 500 && !text.contains("tp_ident_beta"), "{status}");
    for command in [
        "tenant:migrate --domain=acme.example.com",
        "tenant:seed --domain=acme.example.com --module=core",
        "tenant:mark acme --apply",
        "tenant:doctor acme",
    ] {
        fails(&again, command).await;
    }
    passes(&again, "tenant:suspend acme").await;
    for app in [&again, &off] {
        fails(app, "tenant:drop acme --confirm=acme --now --no-backup").await;
        fails(
            app,
            "tenant:migrate-fresh acme --confirm=acme --force --production --no-backup",
        )
        .await;
    }
    assert_eq!(
        mark(&on, "beta").await.as_deref(),
        Some("beta"),
        "untouched"
    );

    // Back to its own, from before the mark.
    sql(&on, point("acme")).await;
    sql(&on, "DROP TABLE tp_ident_acme.tenancy_identity".to_owned()).await;
    fails(&again, "tenant:migrate --domain=acme.example.com").await;
    fails(&again, "tenant:drop acme --confirm=acme --now --no-backup").await;
    passes(&again, "tenant:mark --all").await;
    assert_eq!(mark(&on, "acme").await, None);
    passes(&again, "tenant:mark --all --apply").await;
    assert_eq!(mark(&on, "acme").await.as_deref(), Some("acme"));
    passes(
        &again,
        "tenant:migrate-fresh acme --confirm=acme --force --production --no-backup",
    )
    .await;
    assert_eq!(mark(&on, "acme").await.as_deref(), Some("acme"));
    // The seeder was only refused until now.
    for command in [
        "tenant:activate acme",
        "tenant:seed --domain=acme.example.com --module=core",
        "tenant:suspend acme",
        "tenant:drop acme --confirm=acme --now --no-backup",
    ] {
        passes(&again, command).await;
    }
    clean(&on).await;
}
