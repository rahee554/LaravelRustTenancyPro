//! `tenant:drop --now`: one tenant, at once, after the hook.

#[cfg(feature = "laravel")]
use super::DeletionSchedule;
use super::purge::with_more;
use super::{BeforeDrop, DeleteError};
#[cfg(feature = "laravel")]
use crate::backend::BackendError;
use crate::ops::admin::{AdminError, TenantAdmin, TenantSummary, drop_checked, droppable};
use crate::tenant::TenantId;

/// Drops tenant `id` with no waiting period, after `hook` (a backup, or [`super::NoBackup`]).
/// Returns the hook's note. The checks are those of [`drop_tenant`](crate::ops::admin::drop_tenant)
/// and come first; the port reads the tenant again under its lock. When the hook fails, nothing is
/// dropped.
///
/// # Errors
///
/// [`DeleteError::Admin`] for a refusal, [`DeleteError::NotDropped`] when the hook failed and
/// [`DeleteError::DropFailed`] when the drop did.
pub async fn drop_now(
    admin: &dyn TenantAdmin,
    hook: &dyn BeforeDrop,
    id: &str,
    confirm: Option<&str>,
) -> Result<(TenantId, Option<String>), DeleteError> {
    let tenant = droppable(admin, id, confirm).await?;
    let mut done = match hook.before_drop(&tenant.id, &tenant.database).await {
        Ok(note) => drop_checked(admin, &tenant)
            .await
            .map(|()| note)
            .map_err(|why| not_done(&tenant, why)),
        Err(why) => Err(not_dropped(&tenant, &why.to_string())),
    };
    if let Ok(note) = &mut done {
        *note = with_more(note.take(), hook, &tenant.id).await;
    }
    // Whatever the hook holds is free again, however it ended.
    hook.after_drop(&tenant.id);
    done.map(|note| (tenant.id, note))
}

/// [`drop_now`]. An admin may refuse a tenant whose creation did not finish and made no database,
/// because a database of that name is somebody else's. Such a tenant is given up instead: its record
/// goes, and nothing else is touched.
#[cfg(feature = "laravel")]
pub(crate) async fn drop_or_give_up(
    admin: &dyn TenantAdmin,
    schedule: Option<&dyn DeletionSchedule>,
    hook: &dyn BeforeDrop,
    id: &str,
    confirm: Option<&str>,
) -> Result<(TenantId, Option<String>), DeleteError> {
    let tenant = droppable(admin, id, confirm).await?;
    let done = match hook.before_drop(&tenant.id, &tenant.database).await {
        Ok(note) => match drop_checked(admin, &tenant).await {
            Ok(()) => Ok(note),
            Err(AdminError::Backend(refused)) => match give_up(admin, schedule, &tenant).await {
                Ok(true) => Ok(Some(
                    "its creation made no database; one of that name was not touched".to_owned(),
                )),
                Ok(false) => Err(not_done(&tenant, AdminError::Backend(refused))),
                Err(why) => Err(not_done(&tenant, AdminError::Backend(why))),
            },
            Err(refused) => Err(refused.into()),
        },
        Err(why) => Err(not_dropped(&tenant, &why.to_string())),
    };
    hook.after_drop(&tenant.id);
    done.map(|note| (tenant.id, note))
}

/// Removes the record of a tenant that is unfinished and made no database. `false`: it is not such
/// a tenant, or that is not known, and nothing was changed.
#[cfg(feature = "laravel")]
async fn give_up(
    admin: &dyn TenantAdmin,
    schedule: Option<&dyn DeletionSchedule>,
    tenant: &TenantSummary,
) -> Result<bool, BackendError> {
    let id = &tenant.id;
    let unfinished = matches!(admin.provisioning(id).await, Ok(true));
    if !unfinished || !matches!(admin.owns_database(id, &tenant.database).await, Ok(false)) {
        return Ok(false);
    }
    // A schedule that outlived the record would be due for the next tenant with this id.
    if let Some(schedule) = schedule {
        schedule.cancel(id).await?;
    }
    admin.release(id).await?;
    // It removes nothing when the creation has finished meanwhile.
    Ok(admin.find(id).await?.is_none())
}

fn not_done(tenant: &TenantSummary, why: AdminError) -> DeleteError {
    match why {
        AdminError::Backend(why) => DeleteError::DropFailed {
            id: tenant.id.to_string(),
            cause: why.to_string(),
        },
        refused => refused.into(),
    }
}

fn not_dropped(tenant: &TenantSummary, why: &str) -> DeleteError {
    DeleteError::NotDropped {
        id: tenant.id.to_string(),
        cause: why.to_owned(),
    }
}
