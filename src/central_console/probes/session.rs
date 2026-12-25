//! Sessions in the tenant's own database, through the `web` group: tenancy first, then the
//! framework's `StartSession`, then the crate's session guard. `op=put` stores a value, `op=get`
//! reads it back and counts this session's row in the tenant's own session table. The console then
//! sends the same cookie to another tenant, which must not see the value.

use laravel::db::{self, AssertSqlSafe};
use laravel::http::{Json, Request};
use laravel::session::Session;
use serde_json::{Value, json};

use crate::central_console::state::{query, tenant_of};
use crate::session::TENANT_KEY;

/// `GET /probe/session?op=put&v=` and `?op=get`.
pub(super) async fn show(session: Session, request: Request) -> laravel::Result<Json<Value>> {
    let id = tenant_of(&request)?.tenant().id.as_str().to_owned();
    let settings = laravel::config().session.clone();
    // Only the database driver without a fixed connection follows the tenant (`crate::session`).
    let per_tenant = matches!(settings.driver, laravel::config::session::Driver::Database)
        && settings.connection.is_none();
    if !per_tenant {
        return Ok(Json(json!({
            "tenant": id,
            "skipped": "the application does not keep sessions in the tenant's database: set SESSION_DRIVER=database and leave SESSION_CONNECTION unset",
        })));
    }
    let stamped = session.get::<String>(TENANT_KEY);
    if query(&request, "op") == Some("put") {
        let value = query(&request, "v").unwrap_or_default();
        session.put("tenancy_pro_console", format!("{id}:{value}"));
        return Ok(Json(json!({ "tenant": id, "stamped": stamped })));
    }
    let conn = db::default_connection()?;
    // The table name is the application's own setting, checked here because it is not a parameter.
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let rows = if settings.table.chars().all(plain) {
        let placeholder = if conn.driver_name() == "postgres" {
            "$1"
        } else {
            "?"
        };
        let sql = format!(
            "SELECT COUNT(*) FROM {} WHERE id = {placeholder}",
            settings.table
        );
        let count = conn.query(AssertSqlSafe(sql)).bind(session.id());
        count.scalar::<i64>().await?
    } else {
        None
    };
    Ok(Json(json!({
        "tenant": id,
        "value": session.get::<String>("tenancy_pro_console"),
        "stamped": stamped,
        "rows_in_tenant_db": rows,
    })))
}
