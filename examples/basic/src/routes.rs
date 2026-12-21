//! The example's one route: it answers with the data of the tenant the host resolved to.

use laravel::db;
use laravel::prelude::*;
use laravel_rust_tenancy_pro::TenantContext;
use serde_json::{Value, json};

/// Registers the routes on the `api` group (the tenancy middleware runs first).
pub fn routes(route: &mut Router) {
    route.get("/tenant", show);
}

/// Reads the tenant's own table through the default connection, which inside a tenant scope is
/// that tenant's sqlite file.
async fn show(request: Request) -> laravel::Result<Json<Value>> {
    let id = request.extension::<TenantContext>().or_abort(404)?.tenant().id.as_str().to_owned();
    let conn = db::default_connection()?;
    let name = db::query!(conn, "SELECT value FROM settings WHERE key = 'company_name'")
        .scalar::<String>()
        .await?;
    Ok(Json(json!({ "tenant": id, "company_name": name })))
}
