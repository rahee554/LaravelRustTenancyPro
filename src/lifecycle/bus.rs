//! A framework-free listener bus for the four status-transition events.
//!
//! Each call to [`LifecycleBus::created`], [`activated`](LifecycleBus::activated),
//! [`suspended`](LifecycleBus::suspended) or [`dropped`](LifecycleBus::dropped) builds exactly one
//! event from the tenant's id and status and hands it to every registered listener. A listener
//! cannot undo the transition, so the bus returns nothing and a panic-free listener is expected;
//! with the `laravel` feature, use [`fire`](super::dispatch::fire) to reach the framework's own
//! dispatcher instead.

use std::sync::{Arc, RwLock};

use super::dispatch::{TenantActivated, TenantCreated, TenantDropped, TenantSuspended, Transition};
use crate::tenant::Tenant;

/// One of the four transition events, as a listener receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LifecycleEvent {
    /// See [`TenantCreated`].
    Created(TenantCreated),
    /// See [`TenantActivated`].
    Activated(TenantActivated),
    /// See [`TenantSuspended`].
    Suspended(TenantSuspended),
    /// See [`TenantDropped`].
    Dropped(TenantDropped),
}

impl LifecycleEvent {
    /// The transition this event reports.
    pub fn transition(&self) -> Transition {
        match self {
            Self::Created(_) => Transition::Created,
            Self::Activated(_) => Transition::Activated,
            Self::Suspended(_) => Transition::Suspended,
            Self::Dropped(_) => Transition::Dropped,
        }
    }

    /// The tenant's key.
    pub fn tenant(&self) -> &str {
        match self {
            Self::Created(e) => &e.tenant,
            Self::Activated(e) => &e.tenant,
            Self::Suspended(e) => &e.tenant,
            Self::Dropped(e) => &e.tenant,
        }
    }
}

type Listener = Arc<dyn Fn(&LifecycleEvent) + Send + Sync>;

/// Registered listeners for lifecycle events. Cloning shares the same listeners.
#[derive(Clone, Default)]
pub struct LifecycleBus {
    listeners: Arc<RwLock<Vec<Listener>>>,
}

impl std::fmt::Debug for LifecycleBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LifecycleBus")
            .field("listeners", &self.len())
            .finish()
    }
}

impl LifecycleBus {
    /// An empty bus.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a listener for every transition. Listeners run in registration order.
    pub fn listen(&self, listener: impl Fn(&LifecycleEvent) + Send + Sync + 'static) {
        self.listeners
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(Arc::new(listener));
    }

    /// How many listeners are registered.
    pub fn len(&self) -> usize {
        self.listeners
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Whether no listener is registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Sends one event to every listener.
    pub fn dispatch(&self, event: &LifecycleEvent) {
        // Copy the handles out so a listener may register another without deadlocking.
        let listeners: Vec<Listener> = self
            .listeners
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for listener in listeners {
            listener(event);
        }
    }

    /// Reports that `tenant` was created and stored.
    pub fn created(&self, tenant: &Tenant) {
        self.dispatch(&LifecycleEvent::Created(TenantCreated::from_tenant(tenant)));
    }

    /// Reports that `tenant` was switched on.
    pub fn activated(&self, tenant: &Tenant) {
        self.dispatch(&LifecycleEvent::Activated(TenantActivated::from_tenant(
            tenant,
        )));
    }

    /// Reports that `tenant` was suspended or blocked.
    pub fn suspended(&self, tenant: &Tenant) {
        self.dispatch(&LifecycleEvent::Suspended(TenantSuspended::from_tenant(
            tenant,
        )));
    }

    /// Reports that `tenant`'s database was dropped.
    pub fn dropped(&self, tenant: &Tenant) {
        self.dispatch(&LifecycleEvent::Dropped(TenantDropped::from_tenant(tenant)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenant::{DatabaseName, TenantDatabase, TenantId, TenantStatus};
    use std::sync::Mutex;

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

    fn recorder() -> (LifecycleBus, Arc<Mutex<Vec<LifecycleEvent>>>) {
        let bus = LifecycleBus::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        bus.listen(move |event| sink.lock().expect("lock").push(event.clone()));
        (bus, seen)
    }

    fn only(seen: &Arc<Mutex<Vec<LifecycleEvent>>>) -> LifecycleEvent {
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len(), 1, "exactly one event expected: {seen:?}");
        seen[0].clone()
    }

    #[test]
    fn created_emits_one_event() {
        let (bus, seen) = recorder();
        bus.created(&tenant(TenantStatus::Inactive));
        let event = only(&seen);
        assert_eq!(event.transition(), Transition::Created);
        assert_eq!(event.tenant(), "acme");
    }

    #[test]
    fn activated_emits_one_event() {
        let (bus, seen) = recorder();
        bus.activated(&tenant(TenantStatus::Active));
        let event = only(&seen);
        assert_eq!(event.transition(), Transition::Activated);
        assert!(matches!(event, LifecycleEvent::Activated(e) if e.status == TenantStatus::Active));
    }

    #[test]
    fn suspended_emits_one_event() {
        let (bus, seen) = recorder();
        bus.suspended(&tenant(TenantStatus::Suspended));
        assert_eq!(only(&seen).transition(), Transition::Suspended);
    }

    #[test]
    fn dropped_emits_one_event() {
        let (bus, seen) = recorder();
        bus.dropped(&tenant(TenantStatus::Inactive));
        assert_eq!(only(&seen).transition(), Transition::Dropped);
    }

    #[test]
    fn every_listener_receives_each_event_once() {
        let (bus, first) = recorder();
        let second = Arc::new(Mutex::new(0_u32));
        let counter = Arc::clone(&second);
        bus.listen(move |_| *counter.lock().expect("lock") += 1);
        bus.created(&tenant(TenantStatus::Inactive));
        assert_eq!(first.lock().expect("lock").len(), 1);
        assert_eq!(*second.lock().expect("lock"), 1);
        assert_eq!(bus.len(), 2);
    }

    #[test]
    fn no_event_carries_a_secret_or_password() {
        let (bus, seen) = recorder();
        let t = tenant(TenantStatus::Active);
        bus.created(&t);
        bus.activated(&t);
        bus.suspended(&t);
        bus.dropped(&t);
        let seen = seen.lock().expect("lock");
        assert_eq!(seen.len(), 4);
        for event in seen.iter() {
            let shown = format!("{event:?} {event:#?}");
            for leaked in [PASSWORD, "password", "Secret", "tenant_user", "db.internal"] {
                assert!(!shown.contains(leaked), "{leaked} leaked into {shown}");
            }
        }
    }
}
