//! One value in the tenant's database that the backup test writes, changes and looks for again,
//! and the size of that database.

use laravel::db;
use laravel::http::{Json, Request};
use serde_json::{Value, json};

use super::Probe;
use super::settings::{put, value_of};
use crate::central_console::directory::ConsoleEngine;
use crate::central_console::state::query;
use crate::central_console::stats::brief;

const NAME: &str = "console.kept";

/// `POST /probe/kept?v=`: keeps the value; an empty one removes it.
pub(super) async fn put_value(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let id = probe.id.as_str();
    match query(&request, "v").unwrap_or_default() {
        "" => {
            db::query!(
                "DELETE FROM tenancy_pro_console_settings WHERE tenant_id = {id} AND name = {NAME}"
            )
            .delete()
            .await?;
        }
        value => put(id, NAME, value).await?,
    }
    Ok(Json(json!({ "tenant": probe.id })))
}

/// `GET /probe/kept`: `{tenant, value}`.
pub(super) async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let probe = match Probe::with_tables(&request).await? {
        Ok(probe) => probe,
        Err(skipped) => return Ok(skipped),
    };
    let value = value_of(&probe.id, NAME).await?;
    Ok(Json(json!({ "tenant": probe.id, "value": value })))
}

/// `GET /probe/size`: `{tenant, bytes}`, as the database itself counts them. `null` when it does
/// not tell this login.
pub(super) async fn size(request: Request) -> laravel::Result<Json<Value>> {
    let probe = Probe::of(&request)?;
    let sizes = match probe.engine {
        Some(ConsoleEngine::MySql) => {
            db::query!("SELECT CAST(COALESCE(SUM(data_length + index_length), 0) AS SIGNED) FROM information_schema.tables WHERE table_schema = DATABASE()")
                .scalar::<i64>()
                .await
        }
        Some(ConsoleEngine::Postgres) => {
            db::query!("SELECT pg_database_size(current_database())").scalar::<i64>().await
        }
        _ => {
            db::query!("SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()")
                .scalar::<i64>()
                .await
        }
    };
    let problem = sizes.as_ref().err().map(brief);
    Ok(Json(
        json!({ "tenant": probe.id, "bytes": sizes.ok().flatten(), "problem": problem }),
    ))
}
