//! `tenancy_admin_deletions`: who scheduled a deletion in the console and why. The schedule itself
//! stays where `tenant:schedule-drop` keeps it; a row counts only while that has the same time.

use std::collections::HashMap;

use laravel::db::{Connection, Values, col};

const TABLE: &str = "tenancy_admin_deletions";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reason {
    pub(crate) reason: String,
    pub(crate) actor: String,
    pub(crate) purge_after: i64,
    pub(crate) created_at: i64,
}

/// Stores the reason in place of an earlier one.
pub(crate) async fn save(conn: &Connection, tenant: &str, reason: &Reason) -> laravel::Result<()> {
    conn.transaction(async |_| {
        clear(conn, tenant).await?;
        let row = Values::new()
            .set("tenant_id", tenant)
            .set("reason", reason.reason.as_str())
            .set("actor", reason.actor.as_str())
            .set("purge_after", reason.purge_after)
            .set("created_at", reason.created_at);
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

/// The reasons of these tenants.
pub(crate) async fn for_ids(
    conn: &Connection,
    ids: &[String],
) -> laravel::Result<HashMap<String, Reason>> {
    let rows = conn
        .table(TABLE)
        .select(["tenant_id", "reason", "actor", "purge_after", "created_at"])
        .filter(col("tenant_id").is_in(ids.to_vec()))
        .get::<(String, String, String, i64, i64)>()
        .await?;
    Ok(rows
        .into_iter()
        .map(|(tenant, reason, actor, purge_after, created_at)| {
            let reason = Reason {
                reason,
                actor,
                purge_after,
                created_at,
            };
            (tenant, reason)
        })
        .collect())
}

/// The reason of the deletion scheduled for `purge_after`.
pub(crate) async fn find(
    conn: &Connection,
    tenant: &str,
    purge_after: u64,
) -> laravel::Result<Option<Reason>> {
    let mut found = for_ids(conn, &[tenant.to_owned()]).await?;
    Ok(found.remove(tenant).filter(|row| row.is_of(purge_after)))
}

impl Reason {
    /// Whether it was given for the deletion scheduled for `purge_after`, not for an earlier one.
    pub(crate) fn is_of(&self, purge_after: u64) -> bool {
        u64::try_from(self.purge_after) == Ok(purge_after)
    }
}
