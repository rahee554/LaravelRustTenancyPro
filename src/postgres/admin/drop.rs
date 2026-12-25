//! `tenant:drop`: database, then roles, then the record, with the tenant's row locked.
//!
//! `DROP DATABASE` cannot run in a transaction and runs on the admin connection. A stop after any
//! step leaves the record, and the same command finishes: a missing database or role is done.

use laravel::db::{Connection, col};

use super::mark::{self, DatabaseState};
use super::rows::{self, Stored};
use super::server::{self, Lock};
use super::{PostgresAdminSettings, PostgresTenantAdmin, roles};
use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::DueDrop;
use crate::ops::admin::rows::{connection, failed};
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

/// The checks on the locked row (the command layer's own are advisory).
fn guard(row: &Stored, database: &DatabaseName) -> BackendResult<()> {
    if row
        .status
        .parse::<TenantStatus>()
        .is_ok_and(TenantStatus::is_servable)
    {
        return Err(refused("refusing: the tenant is active"));
    }
    if row.mode.as_deref() != Some("dedicated") {
        return Err(refused(
            "refusing: only a dedicated-mode tenant can be dropped",
        ));
    }
    if !row
        .database
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(database.as_str()))
    {
        return Err(refused("refusing: the tenant row names another database"));
    }
    Ok(())
}

pub(super) async fn drop_tenant(
    admin: &PostgresTenantAdmin,
    id: &TenantId,
    database: &DatabaseName,
    due_at: Option<u64>,
) -> BackendResult<DueDrop> {
    let settings = &admin.settings;
    if database
        .as_str()
        .eq_ignore_ascii_case(&settings.central_database)
    {
        return Err(refused("refusing: that is the central database"));
    }
    let lock = Lock::take(settings, database.as_str()).await?;
    let out = in_central(settings, id, database, due_at).await;
    lock.release().await;
    out
}

async fn in_central(
    settings: &PostgresAdminSettings,
    id: &TenantId,
    database: &DatabaseName,
    due_at: Option<u64>,
) -> BackendResult<DueDrop> {
    let central = connection(&settings.central_connection)?;
    central
        .transaction(async |_| {
            server::keep_idle(&central).await?;
            match destroy(settings, &central, id, database, due_at).await {
                Ok(DueDrop::Dropped) => {}
                other => return Ok(other),
            }
            central
                .table("domains")
                .filter(col("tenant_id").eq(id.as_str()))
                .delete()
                .await?;
            central
                .table("tenants")
                .filter(col("id").eq(id.as_str()))
                .delete()
                .await?;
            Ok(Ok(DueDrop::Dropped))
        })
        .await
        .map_err(failed("deleting the tenant record"))?
}

/// Everything up to the record. `Dropped` means the record is now to be deleted.
async fn destroy(
    settings: &PostgresAdminSettings,
    central: &Connection,
    id: &TenantId,
    database: &DatabaseName,
    due_at: Option<u64>,
) -> BackendResult<DueDrop> {
    let Some(row) = rows::locked(central, id).await? else {
        return Ok(DueDrop::Gone);
    };
    guard(&row, database)?;
    server::endpoint(settings)?.require(&row)?;
    if let Some(now) = due_at
        && !is_due(purge_after(central, id).await?, now)
    {
        return Ok(DueDrop::NotDue);
    }
    let conn = server::server(settings)?;
    let claim = mark::claim(central, &row.id).await?;
    match mark::database_state(&conn, central, database.as_str(), &row.id).await? {
        DatabaseState::Unmarked => {
            return Err(refused(
                "refusing: the database does not carry this tenant's mark, so it is not dropped; \
                 it may belong to another installation, so check whose it is before removing anything",
            ));
        }
        DatabaseState::Ours | DatabaseState::Unsealed => {
            roles::allow_signals(&conn, database, claim).await?;
            server::manager(settings)?
                .drop(database.as_str())
                .await
                .map_err(|_| {
                    refused("dropping the tenant database failed (step 1 of 2; the record is kept)")
                })?;
        }
        DatabaseState::Missing => {}
    }
    roles::remove_marked(&conn, None, database, claim, &settings.roles).await?;
    Ok(DueDrop::Dropped)
}

async fn purge_after(central: &Connection, id: &TenantId) -> BackendResult<Option<i64>> {
    let row = central
        .table("tenant_deletions")
        .select(["purge_after"])
        .filter(col("tenant_id").eq(id.as_str()))
        .lock_for_update()
        .first::<(i64,)>()
        .await
        .map_err(failed("reading the scheduled deletion"))?;
    Ok(row.map(|(at,)| at))
}

fn is_due(purge_after: Option<i64>, now: u64) -> bool {
    purge_after
        .and_then(|at| u64::try_from(at).ok())
        .is_some_and(|at| at <= now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Stored {
        Stored {
            id: "acme".into(),
            database: Some("tenant_acme".into()),
            status: "inactive".into(),
            provisioning: false,
            mode: Some("dedicated".into()),
            host: Some("db:5432".into()),
            port: None,
        }
    }

    #[test]
    fn an_active_shared_or_renamed_tenant_is_not_dropped() {
        let database = DatabaseName::new("tenant_acme").unwrap();
        assert!(guard(&row(), &database).is_ok());
        let mut active = row();
        active.status = "active".into();
        assert!(guard(&active, &database).is_err());
        let mut shared = row();
        shared.mode = Some("default".into());
        assert!(guard(&shared, &database).is_err());
        let other = DatabaseName::new("tenant_other").unwrap();
        assert!(guard(&row(), &other).is_err());
    }

    #[test]
    fn only_a_due_time_drops() {
        assert!(is_due(Some(10), 10));
        for at in [None, Some(11), Some(-1)] {
            assert!(!is_due(at, 10), "{at:?}");
        }
    }
}
