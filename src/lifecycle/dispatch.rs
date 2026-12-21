//! Events for a tenant's status transitions (created, activated, suspended, dropped), and the
//! function that sends them to the application's listeners.
//!
//! Each event carries the tenant's key and its status, nothing else. It is built from a
//! [`TenantId`] and a [`TenantStatus`] (or from a [`Tenant`], of which only those two fields are
//! read), so a database name, host, account or password can't reach it.
//!
//! # When to send
//!
//! Send an event once its transition has finished: after the tenant row is stored for a create,
//! after its status is saved for an activate or suspend, after its database is gone for a drop.
//! The status is the one the tenant has after the transition; for a drop, the one it had when it
//! was dropped.
//!
//! # Framework wiring (`laravel` feature)
//!
//! `fire` hands the event to the framework's own dispatcher, `laravel::event::dispatch`
//! (laravel-rust 0.4.0: `laravel-rust-events-0.4.0/src/event/mod.rs:466`, re-exported at
//! `laravel-rust-0.4.0/src/event.rs:49`). Applications listen with
//! `Dispatcher::listen` or `#[listener]` on an `Event<TenantSuspended>` and so on. That dispatcher
//! accepts any `Send + Sync + 'static` type, which [`TenantEvent`] already requires, so the
//! events need no derive. Inside a database transaction the framework holds the listeners until
//! the outermost commit and drops them on rollback, so a rolled-back transition sends nothing.
//!
//! The transition has already happened when the event is sent, so `fire` never returns a
//! listener's error to the caller. It reports it through `laravel::report`
//! (`laravel-rust-core-0.4.0/src/error.rs:1217`) and returns `Delivery::Failed`. Outside an
//! application context, where the framework's `dispatch` would panic, it sends nothing and returns
//! `Delivery::OutsideApplication`; the check is `laravel::context::Context::current`
//! (`laravel-rust-core-0.4.0/src/context/mod.rs:499`).
//!
//! Without the `laravel` feature the events are plain data. Send them over whatever channel the
//! application uses.

use std::fmt;

use super::TenantEvent;
use crate::tenant::{Tenant, TenantId, TenantStatus};

/// A status transition of one tenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transition {
    /// The tenant was created.
    Created,
    /// The tenant was switched on, so it now serves requests.
    Activated,
    /// The tenant was suspended or blocked, so it no longer serves requests.
    Suspended,
    /// The tenant's database was dropped.
    Dropped,
}

impl Transition {
    /// The transition's name, as it appears in logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Activated => "activated",
            Self::Suspended => "suspended",
            Self::Dropped => "dropped",
        }
    }
}

impl fmt::Display for Transition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

macro_rules! transition_event {
    ($($(#[$doc:meta])* $name:ident => $transition:ident),* $(,)?) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct $name {
            /// The tenant's key.
            pub tenant: String,
            /// The tenant's status after the transition (for a drop, its status when dropped).
            pub status: TenantStatus,
        }

        impl $name {
            /// Which transition this event reports.
            pub const TRANSITION: Transition = Transition::$transition;

            /// The event for the tenant `id`, whose status is now `status`.
            pub fn new(id: &TenantId, status: TenantStatus) -> Self {
                Self {
                    tenant: id.as_str().to_owned(),
                    status,
                }
            }

            /// The event for `tenant`. Only its id and status are read.
            pub fn from_tenant(tenant: &Tenant) -> Self {
                Self::new(&tenant.id, tenant.status)
            }
        }

        impl TenantEvent for $name {
            fn tenant_key(&self) -> &str {
                &self.tenant
            }
        }
    )*};
}

transition_event!(
    /// A tenant was created and stored.
    TenantCreated => Created,
    /// A tenant was switched on.
    TenantActivated => Activated,
    /// A tenant was suspended or blocked.
    TenantSuspended => Suspended,
    /// A tenant's database was dropped.
    TenantDropped => Dropped,
);

/// What [`fire`] did with an event. Never an error: the transition already happened.
#[cfg(feature = "laravel")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Every listener ran, or the framework is holding them until the open transaction commits.
    Delivered,
    /// No application context, so there was no dispatcher to send to. Nothing ran.
    OutsideApplication,
    /// A listener (or the broadcast) failed. The error was reported, not returned.
    Failed,
}

/// Sends `event` to the application's listeners through the framework's dispatcher.
///
/// Call it after the transition has finished. A listener's error is reported with
/// `laravel::report` and turned into [`Delivery::Failed`]; it never undoes the transition.
#[cfg(feature = "laravel")]
pub async fn fire<E: TenantEvent>(event: E) -> Delivery {
    if laravel::context::Context::current().is_none() {
        return Delivery::OutsideApplication;
    }
    match laravel::event::dispatch(event).await {
        Ok(()) => Delivery::Delivered,
        Err(error) => {
            laravel::report(error);
            Delivery::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{LifecycleError, enter_tenant};
    use crate::tenant::{DatabaseName, TenantDatabase};

    const PASSWORD: &str = "not-a-real-password";

    fn tenant(status: TenantStatus) -> Tenant {
        Tenant {
            id: TenantId::new("acme").expect("valid id"),
            status,
            database: TenantDatabase::new(
                "db.internal",
                DatabaseName::new("tenant_acme").expect("valid name"),
                "tenant_user",
                crate::Secret::new(PASSWORD),
            ),
        }
    }

    #[test]
    fn events_carry_only_id_and_status() {
        let t = tenant(TenantStatus::Suspended);
        let event = TenantSuspended::from_tenant(&t);
        assert_eq!(event.tenant, "acme");
        assert_eq!(event.status, TenantStatus::Suspended);
        let shown = format!("{event:?}");
        for leaked in [PASSWORD, "tenant_user", "db.internal", "tenant_acme"] {
            assert!(!shown.contains(leaked), "{leaked} leaked into {shown}");
        }
    }

    #[test]
    fn each_event_names_its_transition() {
        assert_eq!(TenantCreated::TRANSITION, Transition::Created);
        assert_eq!(TenantActivated::TRANSITION, Transition::Activated);
        assert_eq!(TenantSuspended::TRANSITION, Transition::Suspended);
        assert_eq!(TenantDropped::TRANSITION, Transition::Dropped);
        assert_eq!(Transition::Dropped.to_string(), "dropped");
    }

    #[test]
    fn listener_can_enter_an_activated_tenant() {
        let t = tenant(TenantStatus::Active);
        let event = TenantActivated::from_tenant(&t);
        assert!(enter_tenant(&event, Some(&t), None).is_ok());
    }

    #[test]
    fn dropped_tenant_cannot_be_entered() {
        let id = TenantId::new("acme").expect("valid id");
        let event = TenantDropped::new(&id, TenantStatus::Inactive);
        assert_eq!(
            enter_tenant(&event, None, None),
            Err(LifecycleError::NotFound)
        );
    }
}
