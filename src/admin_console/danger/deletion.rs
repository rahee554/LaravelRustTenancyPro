//! The scheduled deletions: the application's own store of them, or the package's table.

use std::sync::Arc;

use super::{is_stopped, seen};
use crate::admin_console::central_name;
use crate::admin_console::registry::TenantRow;
use crate::ops::admin::TenantAdmin;
use crate::ops::delete::{DeletionSchedule, ScheduledDeletion, SqlDeletionSchedule};
use crate::optional::optional;
use crate::tenant::TenantId;

/// What `tenant:purge-due` reads too.
pub(crate) async fn schedule() -> laravel::Result<Arc<dyn DeletionSchedule>> {
    Ok(match optional::<dyn DeletionSchedule>().await? {
        Some(schedule) => schedule.into(),
        None => Arc::new(SqlDeletionSchedule::new(central_name())),
    })
}

/// Every scheduled deletion, the first due first.
pub(crate) async fn scheduled() -> laravel::Result<Vec<ScheduledDeletion>> {
    // After every schedule, and small enough for the signed column.
    let end_of_time = i64::MAX.unsigned_abs();
    let found = schedule().await?.due(end_of_time).await;
    let mut all = found.map_err(|error| laravel::Error::msg(error.to_string()))?;
    all.sort_by(|a, b| {
        a.purge_after
            .cmp(&b.purge_after)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(all)
}

pub(crate) struct Plan {
    pub(crate) tenant: TenantRow,
    /// When it may be deleted, if that is scheduled.
    pub(crate) scheduled: Option<u64>,
    pub(crate) blocked: Option<&'static str>,
    pub(crate) seen: String,
}

/// Whether its create did not finish. An application's own admin may not know; the drop itself
/// checks again.
async fn is_unfinished(admin: &dyn TenantAdmin, id: &str) -> bool {
    match TenantId::new(id) {
        Ok(id) => matches!(admin.provisioning(&id).await, Ok(true)),
        Err(_) => false,
    }
}

pub(crate) async fn plan(admin: &dyn TenantAdmin, tenant: TenantRow) -> laravel::Result<Plan> {
    let scheduled = scheduled()
        .await?
        .into_iter()
        .find(|entry| entry.id.as_str() == tenant.id)
        .map(|entry| entry.purge_after);
    let database = tenant.database.as_deref().unwrap_or_default();
    let blocked = if !is_stopped(&tenant.status) {
        Some("This tenant is active. Suspend it first.")
    } else if database.eq_ignore_ascii_case(admin.central_database()) {
        Some("This tenant's data is in the central database, which is never deleted.")
    } else if is_unfinished(admin, &tenant.id).await {
        Some("Creating this tenant did not finish. Its own page says how to give it up.")
    } else {
        None
    };
    let at = scheduled.map(|at| at.to_string()).unwrap_or_default();
    let seen = seen([tenant.id.as_str(), &tenant.status, database, &at]);
    Ok(Plan {
        scheduled,
        blocked,
        seen,
        tenant,
    })
}
