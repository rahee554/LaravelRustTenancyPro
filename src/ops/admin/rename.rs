//! Changes the name people read for a tenant (`tenants.name`). Nothing is found by it.

use laravel::db::{self, Connection, Values, col};

use crate::tenant::TenantId;

/// Stores `name`, or none. `false` when there is no such tenant.
pub(crate) async fn rename_tenant(
    conn: &Connection,
    id: &TenantId,
    name: Option<&str>,
) -> laravel::Result<bool> {
    let row = || conn.table("tenants").filter(col("id").eq(id.as_str()));
    let values = Values::new()
        .set("name", name)
        .set("updated_at", db::raw!("CURRENT_TIMESTAMP"));
    if row().update(values).await? > 0 {
        return Ok(true);
    }
    // Some servers do not count a row that already held these values.
    Ok(row().use_write_connection().count().await? > 0)
}
