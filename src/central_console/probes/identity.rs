//! Which tenant a request belongs to: the resolved tenant, its connection and what the database
//! says about itself.

use laravel::db;
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use super::database::{expected_database, open_database};
use crate::central_console::fixtures;
use crate::central_console::state::{query, scoped_connection_name, state};

/// `GET /probe/identity`. With `?look=1` it makes no table: it reads what is there.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let tenant = probe.context.tenant();
    let conn = db::default_connection()?;
    let open = open_database(&conn).await?;
    let name = tenant.database.name.as_str();
    // The marker row exists only when the application allows the probe tables.
    let marked = if query(&request, "look") == Some("1") {
        fixtures::owner().await.ok().flatten()
    } else {
        match state().await?.prepare(&tenant.id).await {
            Ok(()) => fixtures::owner().await?,
            Err(_) => None,
        }
    };
    Ok(Json(json!({
        "tenant": probe.id,
        "host": request.host(),
        "status": crate::ops::admin::status_name(tenant.status),
        "database": open,
        "database_matches_record": probe.engine.is_some_and(|e| expected_database(e, name).eq_ignore_ascii_case(&open)),
        "connection": scoped_connection_name(),
        "engine": probe.engine,
        "database_says": marked,
    })))
}
