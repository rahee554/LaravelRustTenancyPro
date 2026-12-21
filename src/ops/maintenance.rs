//! The logic behind `tenant:maintenance`, independent of the framework.
//!
//! - `on` puts one tenant, every tenant (`--all`) or the central application (`--central`) in
//!   maintenance, or changes the message or `Retry-After` of an entry that is there. It needs
//!   `--confirm` equal to the tenant id, `all` or `central`. A tenant must exist ([`TenantAdmin`]).
//! - `off` ends it. It needs no confirmation (it restores service) and no existing tenant, so the
//!   entry of a tenant that was dropped since can still be removed.
//! - `status` lists every entry.
//!
//! Every check (action, scope, message, `Retry-After`, confirmation) runs before the port or the
//! store is called, so a refusal reads and writes nothing. Repeating `on` with the same message
//! and `Retry-After`, or `off` when nothing is in maintenance, writes nothing and sends nothing.
//!
//! # Events (`laravel` feature)
//!
//! For a tenant scope, `on` sends [`TenantMaintenanceStarted`](crate::lifecycle::TenantMaintenanceStarted)
//! when the entry was added or its message or `Retry-After` changed, and `off` sends
//! [`TenantMaintenanceEnded`](crate::lifecycle::TenantMaintenanceEnded) only when an entry was
//! removed. Both go through `lifecycle::fire` after the write. The all-tenants and central scopes
//! send no event: both events name one tenant.
//!
//! # Cache
//!
//! Nothing here can reach a web server's [`MaintenanceCache`](crate::maintenance::MaintenanceCache):
//! the command runs in its own process. Servers see the change when their snapshot expires, or at
//! once when the application calls `invalidate()` on it (for example from a listener).

use super::admin::{AdminError, TenantAdmin};
use crate::backend::BackendError;
use crate::maintenance::{MaintenanceScope, MaintenanceState, MaintenanceStore};
use crate::tenant::TenantId;

/// What `tenant:maintenance` was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceAction {
    /// Start maintenance, or change its message.
    On,
    /// End maintenance.
    Off,
    /// List every entry.
    Status,
}

/// What a start or end changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceChange {
    /// The scope went into maintenance.
    Started,
    /// The scope was in maintenance; its message or `Retry-After` changed (start time kept).
    Updated,
    /// The scope left maintenance.
    Ended,
    /// Nothing changed and nothing was written.
    Unchanged,
}

fn refusal(message: impl Into<String>) -> AdminError {
    AdminError::Backend(BackendError::new(message))
}

/// Parses `on`, `off` or `status`, exactly. Anything else is refused.
pub fn parse_action(value: &str) -> Result<MaintenanceAction, AdminError> {
    match value {
        "on" => Ok(MaintenanceAction::On),
        "off" => Ok(MaintenanceAction::Off),
        "status" => Ok(MaintenanceAction::Status),
        _ => Err(refusal(
            "refusing: the action must be `on`, `off` or `status`",
        )),
    }
}

/// The scope named by exactly one of a tenant id, `--all` and `--central`.
pub fn select_scope(
    id: Option<&str>,
    all: bool,
    central: bool,
) -> Result<MaintenanceScope, AdminError> {
    match (id, all, central) {
        (Some(id), false, false) => Ok(MaintenanceScope::Tenant(TenantId::new(id)?)),
        (None, true, false) => Ok(MaintenanceScope::AllTenants),
        (None, false, true) => Ok(MaintenanceScope::Central),
        _ => Err(refusal(
            "refusing: name exactly one of a tenant id, --all or --central",
        )),
    }
}

/// The `--confirm` value `on` needs for `scope`: the tenant id, `all` or `central`.
pub fn confirmation_for(scope: &MaintenanceScope) -> String {
    match scope {
        MaintenanceScope::Tenant(id) => id.as_str().to_owned(),
        MaintenanceScope::AllTenants => "all".to_owned(),
        MaintenanceScope::Central => "central".to_owned(),
    }
}

/// Requires `confirm` to equal [`confirmation_for`] `scope` exactly (no trimming, no case folding).
pub fn check_confirmation(
    scope: &MaintenanceScope,
    confirm: Option<&str>,
) -> Result<(), AdminError> {
    let expected = confirmation_for(scope);
    if confirm == Some(expected.as_str()) {
        return Ok(());
    }
    Err(match scope {
        MaintenanceScope::Tenant(_) => AdminError::ConfirmationRequired(expected),
        _ => refusal(format!(
            "refusing: pass --confirm={expected} to put {scope} in maintenance"
        )),
    })
}

/// `tenant:maintenance on`: starts maintenance for `scope`, or updates its message and
/// `Retry-After`. `now` is the start time to record (seconds since the Unix epoch) for a new
/// entry; an updated entry keeps its own.
///
/// # Errors
///
/// A refusal ([`AdminError::Backend`] with the reason, [`AdminError::ConfirmationRequired`] for a
/// tenant, [`AdminError::Unknown`] for an unknown tenant) or a port or store failure. A refusal
/// has called neither.
pub async fn start_maintenance(
    admin: &dyn TenantAdmin,
    store: &dyn MaintenanceStore,
    scope: &MaintenanceScope,
    message: Option<String>,
    retry_after: Option<u64>,
    confirm: Option<&str>,
    now: u64,
) -> Result<MaintenanceChange, AdminError> {
    let mut wanted =
        MaintenanceState::new(message, retry_after, now).map_err(|e| refusal(e.to_string()))?;
    check_confirmation(scope, confirm)?;
    if let MaintenanceScope::Tenant(id) = scope
        && admin.find(id).await?.is_none()
    {
        return Err(AdminError::Unknown(id.to_string()));
    }
    let change = match store.load().await?.get(scope) {
        Some(current) if current.same_settings(&wanted) => return Ok(MaintenanceChange::Unchanged),
        Some(current) => {
            wanted.started_at = current.started_at;
            MaintenanceChange::Updated
        }
        None => MaintenanceChange::Started,
    };
    store.put(scope, &wanted).await?;
    #[cfg(feature = "laravel")]
    events::started(scope, &wanted).await;
    Ok(change)
}

/// The tenant lifecycle events, sent after the write. A listener's failure is reported by `fire`
/// and never undoes the change.
#[cfg(feature = "laravel")]
mod events {
    use crate::lifecycle::{TenantMaintenanceEnded, TenantMaintenanceStarted, fire};
    use crate::maintenance::{MaintenanceScope, MaintenanceState};

    pub(super) async fn started(scope: &MaintenanceScope, state: &MaintenanceState) {
        if let MaintenanceScope::Tenant(id) = scope {
            let event = TenantMaintenanceStarted {
                tenant: id.as_str().to_owned(),
                message: state.message.clone(),
                retry_after: state.retry_after_seconds,
            };
            let _ = fire(event).await;
        }
    }

    pub(super) async fn ended(scope: &MaintenanceScope) {
        if let MaintenanceScope::Tenant(id) = scope {
            let event = TenantMaintenanceEnded {
                tenant: id.as_str().to_owned(),
            };
            let _ = fire(event).await;
        }
    }
}

/// `tenant:maintenance off`: ends maintenance for `scope`. [`MaintenanceChange::Unchanged`] when
/// it was not in maintenance.
///
/// # Errors
///
/// The store's failure.
pub async fn end_maintenance(
    store: &dyn MaintenanceStore,
    scope: &MaintenanceScope,
) -> Result<MaintenanceChange, AdminError> {
    if !store.remove(scope).await? {
        return Ok(MaintenanceChange::Unchanged);
    }
    #[cfg(feature = "laravel")]
    events::ended(scope).await;
    Ok(MaintenanceChange::Ended)
}

/// `tenant:maintenance status`: one line per entry (tenants by id, then all tenants, then
/// central), or a single line saying nothing is in maintenance.
///
/// # Errors
///
/// The store's failure.
pub async fn maintenance_status(store: &dyn MaintenanceStore) -> Result<Vec<String>, AdminError> {
    let snapshot = store.load().await?;
    if snapshot.is_empty() {
        return Ok(vec!["Nothing is in maintenance.".to_owned()]);
    }
    Ok(snapshot
        .entries()
        .map(|(scope, state)| {
            format!(
                "{scope}: since {} (unix), retry after {}s, message: {}",
                state.started_at,
                state.retry_after(),
                state.message.as_deref().unwrap_or("(default)")
            )
        })
        .collect())
}

#[cfg(test)]
mod tests;
