//! `tenancy_admin_defaults`: what an owner set for all tenants. No row is "off".

use laravel::db::{Connection, Values, col};

const TABLE: &str = "tenancy_admin_defaults";
/// New tenants start with their homepage on.
pub(crate) const NEW_HOMEPAGE: &str = "homepage.new_tenants";

pub(crate) async fn is_on(conn: &Connection, name: &str) -> laravel::Result<bool> {
    let row = conn
        .table(TABLE)
        .select(["value"])
        .filter(col("name").eq(name))
        .first::<(String,)>()
        .await?;
    Ok(row.is_some_and(|(value,)| value == "on"))
}

pub(crate) async fn set(
    conn: &Connection,
    name: &str,
    on: bool,
    actor: &str,
    now: i64,
) -> laravel::Result<()> {
    conn.transaction(async |_| {
        conn.table(TABLE)
            .filter(col("name").eq(name))
            .delete()
            .await?;
        let row = Values::new()
            .set("name", name)
            .set("value", if on { "on" } else { "off" })
            .set("actor", actor)
            .set("updated_at", now);
        conn.table(TABLE).insert(row).await?;
        Ok(())
    })
    .await
}
