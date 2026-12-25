// Adapted from laravel-rust-tenancy (MIT, Copyright (c) 2026 Jonathan MacGregor), references/laravel-rust-tenancy/src/lifecycle.rs
//! Lifecycle events: records describing a tenant that was provisioned or deprovisioned, went into
//! or out of maintenance, or had its database account's password rotated.
//!
//! The events are plain data, so they can be sent over any queue or channel the application uses.
//! They carry no password: a [`DatabaseAccountRotated`] names the account, never its secret.
//!
//! # Entering a tenant from a listener
//!
//! A listener that needs the tenant's own database must enter its scope again, as a request
//! would. [`enter_tenant`] does that check and returns the [`TenantScope`] to run the work under:
//!
//! - the tenant must be present and its key must match the event's (no match, no scope);
//! - when the event carries a database identity ([`TenantProvisioned`]), the identity the caller
//!   read from the tenant's store must be exactly that one. A listener that runs after the tenant
//!   was deprovisioned and provisioned again under the same key is refused with
//!   [`LifecycleError::StaleEvent`], not run against the new database;
//! - an unservable tenant is refused by [`TenantScope`] itself.
//!
//! Nothing here falls back to the central database. A missing tenant is an error.
//!
//! # Listeners and failures
//!
//! The operation that produced an event has already finished when the event is sent, so a
//! listener's failure must not undo it. Whatever sends these events should log a listener's error
//! and not return it to the caller. Work that must happen belongs in a queued listener, which
//! retries it.

pub mod bus;
pub mod dispatch;

use std::fmt;

pub use bus::{LifecycleBus, LifecycleEvent};
#[cfg(feature = "laravel")]
pub use dispatch::{Delivery, fire};
pub use dispatch::{TenantActivated, TenantCreated, TenantDropped, TenantSuspended, Transition};

use crate::scope::{ScopeError, TenantScope};
use crate::tenant::{Tenant, TenantError, TenantId};

/// An event about one tenant. [`enter_tenant`] uses it to check the tenant it loads.
pub trait TenantEvent: Send + Sync + 'static {
    /// The tenant's key, as the package validated it when it produced the event.
    fn tenant_key(&self) -> &str;

    /// The database identity the event was about, when it carries one. A tenant whose identity
    /// is no longer this one is refused by [`enter_tenant`].
    fn database_identity(&self) -> Option<&str> {
        None
    }
}

/// Why a listener could not enter the tenant an event is about.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LifecycleError {
    /// The event's tenant key isn't a valid tenant id.
    InvalidKey(TenantError),
    /// No tenant was loaded, or the one loaded isn't the event's tenant.
    NotFound,
    /// The tenant's identity is no longer the one the event was about (it was deprovisioned and
    /// provisioned again since), so the listener must not run.
    StaleEvent {
        /// The tenant the stale event was about.
        key: String,
    },
    /// The tenant exists but can't be served (see [`ScopeError`]).
    Scope(ScopeError),
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(err) => write!(f, "tenant event has an invalid key: {err}"),
            Self::NotFound => f.write_str("tenant of the event was not found"),
            Self::StaleEvent { key } => write!(
                f,
                "tenant `{key}` was changed after this event; refusing to run the listener"
            ),
            Self::Scope(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for LifecycleError {}

impl From<TenantError> for LifecycleError {
    fn from(err: TenantError) -> Self {
        Self::InvalidKey(err)
    }
}

impl From<ScopeError> for LifecycleError {
    fn from(err: ScopeError) -> Self {
        Self::Scope(err)
    }
}

/// A tenant's database was provisioned, created or found, migrated and marked ready by one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantProvisioned {
    /// The tenant's key.
    pub tenant: String,
    /// Its database's name.
    pub database: String,
    /// Whether this run created the database (`false` when it continued one that existed).
    pub created: bool,
    /// The tenant migrations this run ran, in order.
    pub migrated: Vec<String>,
    /// The identity the database's marker carries.
    pub identity: Option<String>,
}

/// A tenant was deprovisioned: its stored identity cleared and its database dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantDeprovisioned {
    /// The tenant's key.
    pub tenant: String,
    /// Its database's name.
    pub database: String,
    /// Whether this run dropped a database (`false` when there was none).
    pub dropped: bool,
}

/// A tenant was put into maintenance, or its maintenance message was updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantMaintenanceStarted {
    /// The tenant's key.
    pub tenant: String,
    /// The message shown while it is down.
    pub message: Option<String>,
    /// The `Retry-After` it sends, in seconds.
    pub retry_after: Option<u64>,
}

/// A tenant in maintenance was brought back up. Sent only when it was down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantMaintenanceEnded {
    /// The tenant's key.
    pub tenant: String,
}

/// A tenant's own database account was given a new password, which is stored and works. The
/// password is never in the event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseAccountRotated {
    /// The tenant's key.
    pub tenant: String,
    /// The account the tenant now logs in as.
    pub account: String,
    /// Whether it was a repair: the previous password no longer logs in.
    pub repaired: bool,
}

macro_rules! tenant_event {
    ($($event:ty),* $(,)?) => {$(
        impl TenantEvent for $event {
            fn tenant_key(&self) -> &str {
                &self.tenant
            }
        }
    )*};
}

tenant_event!(
    TenantDeprovisioned,
    TenantMaintenanceStarted,
    TenantMaintenanceEnded,
    DatabaseAccountRotated,
);

impl TenantEvent for TenantProvisioned {
    fn tenant_key(&self) -> &str {
        &self.tenant
    }

    fn database_identity(&self) -> Option<&str> {
        self.identity.as_deref()
    }
}

/// Enters the tenant an event is about, for a listener that needs its database.
///
/// `tenant` is the tenant the caller loaded by the event's key (`None` when it no longer exists).
/// `current_identity` is the identity the tenant's store or database marker reports now, or `None`
/// when the deployment doesn't track one. When it is `Some`, it must equal the event's identity.
/// When the event carries no identity, the check is skipped.
///
/// # Errors
///
/// [`LifecycleError::InvalidKey`] for a bad key, [`LifecycleError::NotFound`] when `tenant` is
/// missing or has another key, [`LifecycleError::StaleEvent`] when the identities differ, and
/// [`LifecycleError::Scope`] when the tenant is not servable.
pub fn enter_tenant<E: TenantEvent + ?Sized>(
    event: &E,
    tenant: Option<&Tenant>,
    current_identity: Option<&str>,
) -> Result<TenantScope, LifecycleError> {
    let key = TenantId::new(event.tenant_key())?;
    let tenant = tenant.ok_or(LifecycleError::NotFound)?;
    if tenant.id != key {
        return Err(LifecycleError::NotFound);
    }
    if let (Some(expected), Some(current)) = (event.database_identity(), current_identity)
        && current != expected
    {
        return Err(LifecycleError::StaleEvent {
            key: key.to_string(),
        });
    }
    Ok(TenantScope::for_tenant(tenant)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenant::{DatabaseName, TenantDatabase, TenantStatus};

    fn tenant(id: &str, status: TenantStatus) -> Tenant {
        Tenant {
            id: TenantId::new(id).expect("valid id"),
            status,
            database: TenantDatabase::new(
                "db.internal",
                DatabaseName::new("tenant_acme").expect("valid name"),
                "tenant_user",
                crate::Secret::new("not-a-real-password"),
            ),
        }
    }

    fn provisioned(identity: Option<&str>) -> TenantProvisioned {
        TenantProvisioned {
            tenant: "acme".into(),
            database: "tenant_acme".into(),
            created: true,
            migrated: vec!["0001_create_items".into()],
            identity: identity.map(str::to_owned),
        }
    }

    #[test]
    fn matching_tenant_enters_scope() {
        let t = tenant("acme", TenantStatus::Active);
        let scope = enter_tenant(&provisioned(Some("id-1")), Some(&t), Some("id-1"));
        assert!(scope.is_ok());
    }

    #[test]
    fn missing_tenant_fails_closed() {
        let event = provisioned(None);
        assert_eq!(
            enter_tenant(&event, None, None),
            Err(LifecycleError::NotFound)
        );
    }

    #[test]
    fn other_tenant_is_not_entered() {
        let other = tenant("globex", TenantStatus::Active);
        let event = provisioned(None);
        assert_eq!(
            enter_tenant(&event, Some(&other), None),
            Err(LifecycleError::NotFound)
        );
    }

    #[test]
    fn reprovisioned_identity_is_refused() {
        let t = tenant("acme", TenantStatus::Active);
        let event = provisioned(Some("old-id"));
        assert_eq!(
            enter_tenant(&event, Some(&t), Some("new-id")),
            Err(LifecycleError::StaleEvent { key: "acme".into() })
        );
    }

    #[test]
    fn untracked_identity_is_not_checked() {
        let t = tenant("acme", TenantStatus::Active);
        assert!(enter_tenant(&provisioned(Some("id-1")), Some(&t), None).is_ok());
    }

    #[test]
    fn unservable_tenant_is_refused() {
        let t = tenant("acme", TenantStatus::Suspended);
        let event = TenantMaintenanceEnded {
            tenant: "acme".into(),
        };
        assert!(matches!(
            enter_tenant(&event, Some(&t), None),
            Err(LifecycleError::Scope(_))
        ));
    }
}
