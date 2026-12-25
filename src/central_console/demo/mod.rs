//! The demo behind [`TenancyConsoleProvider::demo`](super::TenancyConsoleProvider::demo): tenants to
//! test the crate with, in an application that has none. It makes them itself, on the first start:
//!
//! - ten SQLite tenants (`TENANCY_TEST_TENANTS`) in the crate's default folders,
//!   `storage/tenants/tenantN/database/`;
//! - two MySQL or MariaDB tenants when `TP_MYSQL_ROOT_PASSWORD` is set (`TP_MYSQL_ADDR`), and two
//!   PostgreSQL tenants when `TP_PG_ADMIN_PASSWORD` is set (`TP_PG_ADDR`), each with a database and
//!   a login of its own.
//!
//! What it may touch is narrow. Its registry is a SQLite file of its own, never the application's
//! database. Every folder, database and login it makes carries the demo's mark (`ownership`), and
//! one with the same name but without the mark is left alone and reported. Nothing runs unless the
//! page is on: the same switches decide.

mod commands;
mod console;
mod drop;
mod mysql;
mod open;
mod ownership;
#[cfg(feature = "postgres")]
mod postgres;
mod registry;
mod roster;
mod router;
mod schema;
mod settings;
mod setup;
mod sqlite;

pub(super) use console::Demo;
pub(super) use open::DemoState;
pub(super) use roster::CONNECTION;
pub(super) use settings::DemoSettings;
pub(super) use setup::configure;

use serde_json::{Value, json};

/// The demo's queue connection, when the demo is on.
pub(super) fn queue_connection() -> Option<String> {
    let queues = &laravel::config().queue.connections;
    queues
        .contains_key(CONNECTION)
        .then(|| CONNECTION.to_owned())
}

/// The demo's database cache store, when the demo is on.
pub(super) fn cache_store() -> Option<String> {
    let stores = &laravel::config().cache.stores;
    stores
        .contains_key(CONNECTION)
        .then(|| CONNECTION.to_owned())
}

/// The demo's state, when the demo is on.
pub(super) async fn state() -> Option<laravel::container::Inject<DemoState>> {
    laravel::resolve::<DemoState>().await.ok()
}

/// What the demo made, for the page. `null` without the demo.
pub(super) async fn summary() -> Option<Value> {
    let state = state().await?;
    Some(json!({ "servers": state.outcomes() }))
}

/// Whether the demo made this tenant: its registry has it, and what it made carries the demo's
/// mark. The id alone never counts.
pub(super) async fn owns(id: &str) -> bool {
    match state().await {
        Some(state) => ownership::made_by_demo(&state, id).await,
        None => false,
    }
}
