//! A tenant suspended or deleted by another process is no longer served from this one's cache.

use std::time::Duration;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::{self, Values};

use super::cache_tests::{HOST, active_acme, registry_for, resolve, tenant};
use super::status_watch::StatusWatch;
use super::*;
use crate::tenant::TenantStatus;

const NOW: Duration = Duration::ZERO;
const LATER: Duration = Duration::from_secs(3600);

fn app(name: &str, provider: bool) -> Application {
    let file = format!("tp_watch_{name}_{}.sqlite", std::process::id());
    let path = std::env::temp_dir().join(file);
    let _ = std::fs::remove_file(&path);
    Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_env("SESSION_DRIVER", "database")
        .with_providers(move |providers| {
            if provider {
                providers.add(crate::TenancyServiceProvider::new());
            }
        })
        .with_config(move |config, _| {
            let options = SqliteOptions::new().filename(&path).create_if_missing(true);
            let central = ConnectionConfig::sqlite(options);
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .create()
}

async fn run(sql: &'static str) {
    let conn = db::connection("central").expect("central");
    conn.query(sql).statement().await.expect("runs");
}

async fn table(status: &str) {
    run("CREATE TABLE tenants (id TEXT PRIMARY KEY, status TEXT NOT NULL)").await;
    let row = Values::new().set("id", "acme").set("status", status);
    let conn = db::connection("central").expect("central");
    conn.table("tenants").insert(row).await.expect("a tenant");
}

/// How `acme` is answered once `watch` followed the table, and how often its record was loaded.
async fn after(watch: StatusWatch, now: TenantStatus) -> (Result<(), ResolveRequestError>, usize) {
    let registry = registry_for(&TenancyConfig::default());
    let (backend, loader) = active_acme();
    let first = resolve(&registry, &backend, &loader, HOST).await;
    first.expect("active at first");
    // Another process writes; the cache does not know.
    loader.put(tenant("acme", now));
    watch.follow(&registry).await;
    let then = resolve(&registry, &backend, &loader, HOST).await;
    (then.map(drop), loader.calls())
}

#[laravel::test]
async fn a_status_written_by_another_process_is_followed() {
    app("changed", true)
        .scope(async || {
            table("suspended").await;
            let seen = after(StatusWatch::every(NOW), TenantStatus::Suspended).await;
            assert_eq!(seen.0, Err(ResolveRequestError::NotServable));
        })
        .await;
}

#[laravel::test]
async fn a_deleted_tenant_is_followed_and_an_unchanged_one_stays_cached() {
    app("deleted", true)
        .scope(async || {
            table("active").await;
            let kept = after(StatusWatch::every(NOW), TenantStatus::Active).await;
            assert_eq!(kept, (Ok(()), 1));
            run("DELETE FROM tenants").await;
            let asked = after(StatusWatch::every(NOW), TenantStatus::Suspended).await;
            assert_eq!(asked.0, Err(ResolveRequestError::NotServable));
        })
        .await;
}

#[laravel::test]
async fn nothing_is_asked_before_the_time_is_over() {
    app("early", true)
        .scope(async || {
            table("suspended").await;
            let watch = StatusWatch::every(LATER);
            // Uses up the first turn.
            watch.follow(&registry_for(&TenancyConfig::default())).await;
            let seen = after(watch, TenantStatus::Suspended).await;
            assert_eq!(seen, (Ok(()), 1));
        })
        .await;
}

#[laravel::test]
async fn a_table_that_cannot_be_read_and_an_application_without_the_provider_change_nothing() {
    for (name, provider) in [("unread", true), ("plain", false)] {
        app(name, provider)
            .scope(async || {
                if !provider {
                    table("suspended").await;
                }
                let seen = after(StatusWatch::every(NOW), TenantStatus::Suspended).await;
                assert_eq!(seen, (Ok(()), 1), "{name}");
            })
            .await;
    }
}
