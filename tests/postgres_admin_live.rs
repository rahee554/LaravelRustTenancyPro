//! The PostgreSQL `TenantAdmin` against a live server (ADR-0015): create, use, isolation of two
//! tenants, a restart after each create step, the crash windows, refusals and drop with open
//! sessions. Functions planted in the admin connection's database must never run.
//!
//! The same run is made with a superuser administrator and, on PostgreSQL 15 or later, with one
//! that has only `CREATEDB` and `CREATEROLE`.
//!
//! Needs a disposable PostgreSQL 13+ server and a superuser login, given as
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres?sslmode=disable`:
//!
//! `cargo test --features postgres --test postgres_admin_live -- --ignored --test-threads=1`
//!
//! Without the variable it writes a `SKIPPED` line and returns. Scratch objects are only the
//! database `tp_pa_central`, the databases `tp_pa_t_*` and their roles, the role `tp_pa_dba` and three
//! functions in schema `public` of the URL's database, each dropped by its exact
//! name before and after the run. The URL and passwords are never printed.

#![cfg(feature = "postgres")]

#[path = "postgres_admin/app.rs"]
mod app;
#[path = "postgres_admin/scenarios.rs"]
mod scenarios;
#[path = "postgres_admin/security.rs"]
mod security;
#[allow(dead_code)]
#[path = "postgres_canary/support.rs"]
mod support;

use app::{limited_app, limited_supported, live_app, prepare, reset};
use support::{Server, skip, url};

#[laravel::test(app = live_app)]
#[ignore = "needs a live PostgreSQL 13+ server: set TENANCY_PG_URL"]
async fn the_postgres_admin_creates_isolates_resumes_and_drops_tenants() {
    run_all(
        "the_postgres_admin_creates_isolates_resumes_and_drops_tenants",
        false,
    )
    .await;
}

#[laravel::test(app = limited_app)]
#[ignore = "needs a live PostgreSQL 15+ server: set TENANCY_PG_URL"]
async fn an_administrator_without_superuser_does_the_same() {
    run_all("an_administrator_without_superuser_does_the_same", true).await;
}

async fn run_all(test: &str, limited: bool) {
    let Some(url) = url() else {
        skip(test);
        return;
    };
    let server = Server::parse(&url).unwrap_or_else(|e| panic!("{e}"));
    reset().await;
    if limited && !limited_supported().await.unwrap_or_else(|e| panic!("{e}")) {
        support::report("the limited administrator needs PostgreSQL 15+: not run");
        return;
    }
    let outcome = match prepare(&server, limited).await {
        Ok(()) => scenarios::all(&server, limited).await,
        Err(e) => Err(e),
    };
    reset().await;
    if let Err(e) = outcome {
        panic!("{e}");
    }
}
