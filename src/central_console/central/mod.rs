//! The page's own side: what its JSON API answers. The Admin Console calls these outside the `web`
//! and `api` groups, so no tenant middleware runs for them (see `call`).

mod browsing;
pub(super) mod client;
pub(super) mod engines;
pub(super) mod flow;
pub(super) mod heavy;
pub(super) mod identity;
mod impersonation;
pub(super) mod jobs;
pub(super) mod live;
pub(super) mod ops;
mod pool;
mod registry;
pub(super) mod render;
mod resolvers;
pub(super) mod rows;
pub(super) mod run;
pub(super) mod stores;
pub(super) mod tenants;
pub(super) mod tokens;
pub(super) mod workers;

use laravel::db;
use laravel::http::Json;
use serde_json::{Value, json};

use super::stats::brief;

pub(super) async fn ping() -> Json<Value> {
    Json(json!({ "console": "tenancy-pro" }))
}

/// Outside a tenant's scope the default connection must be the crate's sentinel: a query that names
/// no connection fails instead of reaching the central database.
pub(super) async fn fail_closed() -> Json<Value> {
    let outcome = db::query!("SELECT 1").scalar::<i64>().await;
    Json(json!({
        "default_connection": db::manager().default_connection_name(),
        "unscoped_query_refused": outcome.is_err(),
        "detail": match outcome {
            Ok(_) => "the query ran on the central database".to_owned(),
            Err(error) => brief(error),
        },
    }))
}
