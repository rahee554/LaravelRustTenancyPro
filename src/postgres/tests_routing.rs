//! Routing tests: the shared pool budget with a recording registrar. No server is needed.

use std::sync::{Arc, Mutex};

use laravel::config::database::{ConnectionConfig, Source};
use laravel::time::ExactDuration;

use super::*;
use crate::middleware::{ConnectionSettings, RoutingError, TenantContext};
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, PoolLimits};
use crate::tenant::{Tenant, TenantStatus};

const PASSWORD: &str = "pool-test-password";

/// Records what the budget registers and removes.
#[derive(Default)]
struct Recorder {
    added: Mutex<Vec<(String, ConnectionConfig)>>,
    removed: Mutex<Vec<String>>,
}

impl ConnectionRegistrar for Recorder {
    fn add(&self, name: &str, config: ConnectionConfig) {
        self.added.lock().unwrap().push((name.to_owned(), config));
    }

    fn remove(&self, name: &str) {
        self.removed.lock().unwrap().push(name.to_owned());
    }
}

impl Recorder {
    fn added_names(&self) -> Vec<String> {
        self.added
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }
}

fn settings() -> PostgresConnectionSettings {
    PostgresConnectionSettings::new(ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    })
}

fn context(tenant: Tenant) -> TenantContext {
    TenantContext::new(Arc::new(tenant))
}

#[test]
fn no_tenant_fails_closed_and_registers_nothing() {
    let pools = PoolBudget::new(PoolLimits::new(2, 4, 2).unwrap());
    let recorder = Recorder::default();
    let routed = route_postgres(None, &pools, &settings(), &recorder);
    assert_eq!(routed.err(), Some(RoutingError::MissingTenant));
    assert!(recorder.added_names().is_empty());
    assert!(recorder.removed.lock().unwrap().is_empty());
}

#[test]
fn a_tenant_that_is_not_servable_gets_no_connection() {
    let pools = PoolBudget::new(PoolLimits::new(2, 4, 2).unwrap());
    let recorder = Recorder::default();
    let mut t = tenant("acme");
    t.status = TenantStatus::Suspended;
    let id = t.id.clone();
    let routed = route_postgres(Some(&context(t)), &pools, &settings(), &recorder);
    assert_eq!(
        routed.err(),
        Some(RoutingError::NotServable(TenantStatus::Suspended))
    );
    assert!(recorder.added_names().is_empty());
    assert!(!pools.is_open(&id));
}

#[test]
fn invalid_settings_are_refused_before_the_budget_is_touched() {
    let pools = PoolBudget::new(PoolLimits::new(2, 4, 2).unwrap());
    let recorder = Recorder::default();
    for host in ["secret-host:abc", "-h", ""] {
        let mut t = tenant("acme");
        t.database.host = host.into();
        let id = t.id.clone();
        let routed = route_postgres(Some(&context(t)), &pools, &settings(), &recorder);
        assert_eq!(
            routed.err(),
            Some(RoutingError::InvalidSettings),
            "{host:?}"
        );
        assert!(!pools.is_open(&id));
    }
    let mut t = tenant("acme");
    t.database.username = String::new();
    let routed = route_postgres(Some(&context(t)), &pools, &settings(), &recorder);
    assert_eq!(routed.err(), Some(RoutingError::InvalidSettings));
    assert!(recorder.added_names().is_empty());
}

#[test]
fn a_servable_tenant_is_routed_to_its_own_postgres_connection() {
    let pools = PoolBudget::new(PoolLimits::new(2, 4, 2).unwrap());
    let recorder = Recorder::default();
    let acme = context(tenant("acme"));
    let Ok(lease) = route_postgres(Some(&acme), &pools, &settings(), &recorder) else {
        panic!("a servable tenant must be routed");
    };
    assert_eq!(lease.connection_name(), "tenant:acme");
    assert_eq!(recorder.added_names(), ["tenant:acme"]);
    let added = recorder.added.lock().unwrap();
    let config = &added[0].1;
    assert_eq!(config.max_connections, 2);
    let Source::Postgres(options) = &config.source else {
        panic!("expected typed PostgreSQL options");
    };
    assert_eq!(options.port, 5432);
    assert_eq!(options.database.as_deref(), Some("tenant_acme"));
    let debug = format!("{config:?} {:?}", lease.connection_name());
    assert!(!debug.contains(PASSWORD), "{debug}");
}

#[test]
fn an_idle_pool_is_evicted_for_another_tenant_and_unregistered() {
    let pools = PoolBudget::new(PoolLimits::new(2, 2, 1).unwrap());
    let recorder = Recorder::default();
    let (acme, beta) = (context(tenant("acme")), context(tenant("beta")));
    let first = route_postgres(Some(&acme), &pools, &settings(), &recorder);
    assert!(first.is_ok());
    drop(first);
    let second = route_postgres(Some(&beta), &pools, &settings(), &recorder);
    let name = second.ok().map(|lease| lease.connection_name().to_owned());
    assert_eq!(name.as_deref(), Some("tenant:beta"));
    assert_eq!(*recorder.removed.lock().unwrap(), ["tenant:acme"]);
    assert_eq!(recorder.added_names(), ["tenant:acme", "tenant:beta"]);
}
