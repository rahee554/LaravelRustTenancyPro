//! The real budget against a plain list of pools, over every sequence of five calls. The list is the
//! model of `proofs/models/pool.py` and `pool_place.py`, which are proved for every state and not only
//! for five calls.

use std::collections::HashMap;
use std::sync::Mutex;

use super::tests::{id, tenant};
use super::*;
use crate::tenant::{Tenant, TenantDatabase};

const TENANTS: [&str; 3] = ["a", "b", "c"];

/// The version of a tenant's settings. The first two differ in the login only.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Settings {
    First,
    Rotated,
    /// Another server.
    Moved,
}

use Settings::{First, Moved, Rotated};

#[derive(Clone, Copy, Debug)]
enum Call {
    Acquire(usize, Settings),
    /// With a record that was read before every other one.
    AcquireOld(usize, Settings),
    Release(usize),
    Evict(usize),
}

const CALLS: [Call; 12] = [
    Call::Acquire(0, First),
    Call::Acquire(1, First),
    Call::Acquire(2, First),
    Call::Acquire(0, Rotated),
    Call::Acquire(0, Moved),
    Call::AcquireOld(0, First),
    Call::AcquireOld(0, Moved),
    Call::Release(0),
    Call::Release(1),
    Call::Release(2),
    Call::Evict(0),
    Call::Evict(1),
];

/// The settings each open connection was registered with. A second registration of an open name
/// replaces the first, as in the framework; that is allowed for a changed login only.
#[derive(Default)]
struct Registry {
    open: Mutex<HashMap<String, TenantDatabase>>,
    replaced: Mutex<u64>,
}

impl ConnectionSink for Registry {
    fn register(&self, name: &str, tenant: &Tenant, _max: u32) {
        let new = tenant.database.clone();
        let mut open = self.open.lock().unwrap();
        if let Some(old) = open.insert(name.to_owned(), new.clone()) {
            assert_ne!(old, new, "{name} registered twice");
            let same_login = TenantDatabase {
                username: new.username.clone(),
                password: new.password.clone(),
                ..old
            };
            assert_eq!(same_login, new, "{name}: more than the login was replaced");
            *self.replaced.lock().unwrap() += 1;
        }
    }
    fn unregister(&self, name: &str) {
        let old = self.open.lock().unwrap().remove(name);
        assert!(old.is_some(), "{name} unregistered but was not registered");
    }
}

struct Pool {
    tenant: usize,
    settings: Settings,
    leases: u64,
}

/// The pools from least to most recently used, how often a pool in use got a new login, and for each
/// tenant whether the newest record that was admitted was of the other server.
#[derive(Default)]
struct List(Vec<Pool>, u64, [Option<bool>; TENANTS.len()]);

impl List {
    fn take(&mut self, tenant: usize) -> Option<Pool> {
        let at = self.0.iter().position(|pool| pool.tenant == tenant)?;
        Some(self.0.remove(at))
    }

    fn acquire(
        &mut self,
        tenant: usize,
        mut settings: Settings,
        old: bool,
        room: usize,
    ) -> Result<(), PoolError> {
        // An older record of another server opens and replaces nothing, with a pool or without one. A
        // newer one is remembered whatever becomes of its pool.
        let other = settings == Moved;
        if old && self.2[tenant].is_some_and(|newest| newest != other) {
            return Err(PoolError::SettingsChanged);
        }
        self.2[tenant] = Some(other);
        let mut leases = 1;
        // An older login is set aside for the one of the open pool.
        if let Some(pool) = self.0.iter().find(|pool| pool.tenant == tenant)
            && old
            && (pool.settings == Moved) == (settings == Moved)
        {
            settings = pool.settings;
        }
        match self.0.iter().find(|pool| pool.tenant == tenant) {
            Some(pool) if pool.settings == settings => leases = pool.leases + 1,
            Some(pool) if pool.leases > 0 => {
                if pool.settings == Moved || settings == Moved {
                    return Err(PoolError::SettingsChanged);
                }
                leases = pool.leases + 1;
                self.1 += 1;
            }
            _ => {}
        }
        self.take(tenant);
        if self.0.len() == room {
            let Some(idle) = self.0.iter().position(|pool| pool.leases == 0) else {
                let open_pools = u32::try_from(room).unwrap();
                return Err(PoolError::Exhausted { open_pools });
            };
            self.0.remove(idle);
        }
        self.0.push(Pool {
            tenant,
            settings,
            leases,
        });
        Ok(())
    }
}

fn with_settings(name: &str, settings: Settings) -> Tenant {
    let mut tenant = tenant(name);
    match settings {
        First => {}
        Rotated => tenant.database.username = "rotated".to_owned(),
        Moved => tenant.database.host = "db2.internal".to_owned(),
    }
    tenant
}

fn check_calls(calls: &[Call], room: u32) {
    let budget = PoolBudget::new(PoolLimits::new(1, room, 9).unwrap());
    let sink = Registry::default();
    let mut list = List::default();
    let mut held: Vec<PoolLease> = Vec::new();
    for call in calls {
        match *call {
            Call::Acquire(who, settings) | Call::AcquireOld(who, settings) => {
                let old = matches!(call, Call::AcquireOld(..));
                let read = if old {
                    ReadTime::between(0, 0)
                } else {
                    ReadTime::now()
                };
                let tenant = with_settings(TENANTS[who], settings);
                let lease = budget.acquire_read(&tenant, read, &sink);
                let expected = list.acquire(who, settings, old, room as usize);
                assert_eq!(lease.as_ref().err(), expected.err().as_ref(), "{calls:?}");
                held.extend(lease);
            }
            Call::Release(who) => {
                let Some(at) = held.iter().position(|l| *l.tenant() == id(TENANTS[who])) else {
                    return; // the same as a shorter sequence without this call
                };
                drop(held.remove(at));
                let mut pool = list.take(who).expect("a leased pool is open");
                pool.leases -= 1;
                list.0.push(pool);
            }
            Call::Evict(who) => {
                let idle = list.0.iter().any(|p| p.tenant == who && p.leases == 0);
                assert_eq!(budget.evict(&id(TENANTS[who]), &sink), idle, "{calls:?}");
                if idle {
                    list.take(who);
                }
            }
        }
        let stats = budget.stats();
        assert!(stats.reserved_connections <= u64::from(room), "{calls:?}");
        assert_eq!(stats.open_pools as usize, list.0.len(), "{calls:?}");
        assert_eq!(*sink.replaced.lock().unwrap(), list.1, "{calls:?}");
        for (who, name) in TENANTS.iter().enumerate() {
            let pool = list.0.iter().find(|pool| pool.tenant == who);
            assert_eq!(budget.is_open(&id(name)), pool.is_some(), "{calls:?}");
            assert_eq!(budget.leases(&id(name)), pool.map_or(0, |p| p.leases));
            // Open exactly when the list says so, on the settings of the last served call.
            assert_eq!(
                sink.open.lock().unwrap().get(&format!("tenant:{name}")),
                pool.map(|p| with_settings(name, p.settings).database)
                    .as_ref(),
                "{calls:?}"
            );
        }
    }
}

fn check_every_sequence(length: u32, room: u32) {
    let kinds = CALLS.len();
    for number in 0..kinds.pow(length) {
        let calls: Vec<Call> = (0..length)
            .map(|at| CALLS[number / kinds.pow(at) % kinds])
            .collect();
        check_calls(&calls, room);
    }
}

#[test]
fn every_sequence_of_calls_keeps_the_budget_and_the_leased_pools() {
    check_every_sequence(4, 1);
    check_every_sequence(5, 2);
    check_every_sequence(4, 3);
}
