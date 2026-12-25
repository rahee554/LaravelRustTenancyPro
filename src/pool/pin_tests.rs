//! What a connection is pinned to is part of what a pool must match, over every order of calls.

use std::collections::HashMap;
use std::sync::Mutex;

use super::tests::tenant;
use super::*;
use crate::secret::Secret;
use crate::tenant::Tenant;

type Opened = (Option<&'static str>, String);

/// The pin and login each open name was registered with, and how often it was.
#[derive(Default)]
struct Registry {
    open: Mutex<HashMap<String, Opened>>,
    times: Mutex<u64>,
}

struct Caller<'a>(&'a Registry, Option<&'static str>);

impl ConnectionSink for Caller<'_> {
    fn register(&self, name: &str, tenant: &Tenant, _max: u32) {
        let with = (self.1, tenant.database.password.expose().to_owned());
        self.0.open.lock().unwrap().insert(name.to_owned(), with);
        *self.0.times.lock().unwrap() += 1;
    }
    fn unregister(&self, name: &str) {
        self.0.open.lock().unwrap().remove(name);
    }
    fn pin(&self) -> Option<&str> {
        self.1
    }
}

const PINS: [Option<&str>; 3] = [None, Some("first"), Some("second")];

#[derive(Clone, Copy, Debug)]
enum Call {
    /// With a pin, and the old or the new login.
    Acquire(usize, bool),
    /// The old login, in a record read before every other one.
    Late(usize),
    Release,
    Evict,
}

/// Every order of five calls: a lease is only given on a connection with the caller's own pin, and a
/// registration never keeps the check of an earlier one.
#[test]
fn a_lease_always_has_the_pin_it_was_asked_for() {
    let mut calls = vec![Call::Release, Call::Evict];
    for pin in 0..PINS.len() {
        calls.extend([
            Call::Acquire(pin, false),
            Call::Acquire(pin, true),
            Call::Late(pin),
        ]);
    }
    let (mut granted, mut refused) = (0_u64, 0_u64);
    for order in 0..calls.len().pow(5) {
        let (mut rest, mut said) = (order, Vec::new());
        let registry = Registry::default();
        let budget = PoolBudget::new(PoolLimits::new(1, 2, 2).unwrap());
        let early = ReadTime::now();
        let mut leases: Vec<(PoolLease, u64)> = Vec::new();
        for _ in 0..5 {
            let call = calls[rest % calls.len()];
            rest /= calls.len();
            said.push(call);
            let (pin, new, late) = match call {
                Call::Acquire(pin, new) => (pin, new, false),
                Call::Late(pin) => (pin, false, true),
                Call::Release => {
                    leases.pop();
                    continue;
                }
                Call::Evict => {
                    budget.evict(&tenant("a").id, &Caller(&registry, None));
                    continue;
                }
            };
            let mut wanted = tenant("a");
            if new {
                wanted.database.password = Secret::new("rotated");
            }
            let read = if late { early } else { ReadTime::now() };
            let caller = Caller(&registry, PINS[pin]);
            match budget.acquire_read(&wanted, read, &caller) {
                Ok(lease) => {
                    let open = registry.open.lock().unwrap();
                    let (has, login) = &open[lease.connection_name()];
                    assert_eq!(*has, PINS[pin], "{said:?}");
                    if !late {
                        assert_eq!(login, wanted.database.password.expose(), "{said:?}");
                    }
                    let at = *registry.times.lock().unwrap();
                    #[cfg(feature = "laravel")]
                    for (other, then) in &leases {
                        let same = std::ptr::eq(other.check(), lease.check());
                        assert_eq!(same, *then == at, "{said:?}");
                    }
                    leases.push((lease, at));
                    granted += 1;
                }
                Err(why) => {
                    // Only an old login that would need a new connection waits for a newer record.
                    assert!(late && why == PoolError::SettingsChanged, "{said:?} {why}");
                    refused += 1;
                }
            }
        }
    }
    assert!(granted > 0 && refused > 0);
}
