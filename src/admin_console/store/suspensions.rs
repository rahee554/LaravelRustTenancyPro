//! `tenancy_admin_suspensions`: the reason of a suspension made from the console. The tenant's
//! status stays in `tenants`; a row counts only while that status is `suspended`.

use laravel::db::{Connection, Values, col};

const TABLE: &str = "tenancy_admin_suspensions";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Suspension {
    pub(crate) reason: String,
    pub(crate) show_visitors: bool,
    pub(crate) actor: String,
    pub(crate) created_at: i64,
}

/// Stores the reason in place of an earlier one.
pub(crate) async fn save(
    conn: &Connection,
    tenant: &str,
    suspension: &Suspension,
) -> laravel::Result<()> {
    conn.transaction(async |_| {
        clear(conn, tenant).await?;
        let row = Values::new()
            .set("tenant_id", tenant)
            .set("reason", suspension.reason.as_str())
            .set("show_visitors", suspension.show_visitors)
            .set("actor", suspension.actor.as_str())
            .set("created_at", suspension.created_at);
        conn.table(TABLE).insert(row).await?;
        Ok(())
    })
    .await
}

pub(crate) async fn clear(conn: &Connection, tenant: &str) -> laravel::Result<()> {
    conn.table(TABLE)
        .filter(col("tenant_id").eq(tenant))
        .delete()
        .await?;
    Ok(())
}

pub(crate) async fn find(conn: &Connection, tenant: &str) -> laravel::Result<Option<Suspension>> {
    let row = conn
        .table(TABLE)
        .select(["reason", "show_visitors", "actor", "created_at"])
        .filter(col("tenant_id").eq(tenant))
        .first::<(String, bool, String, i64)>()
        .await?;
    Ok(
        row.map(|(reason, show_visitors, actor, created_at)| Suspension {
            reason,
            show_visitors,
            actor,
            created_at,
        }),
    )
}

/// The reason visitors of `host` may read: its tenant is suspended and the operator ticked it.
pub(crate) async fn shown_for_host(
    conn: &Connection,
    host: &str,
) -> laravel::Result<Option<String>> {
    let owner = conn
        .table("domains")
        .select(["tenant_id"])
        .filter(col("domain").eq(host))
        .first::<(String,)>()
        .await?;
    let Some((tenant,)) = owner else {
        return Ok(None);
    };
    let suspended = conn
        .table("tenants")
        .filter(col("id").eq(tenant.as_str()))
        .filter(col("status").eq("suspended"))
        .count()
        .await?;
    if suspended == 0 {
        return Ok(None);
    }
    Ok(find(conn, &tenant)
        .await?
        .filter(|row| row.show_visitors)
        .map(|row| row.reason))
}
