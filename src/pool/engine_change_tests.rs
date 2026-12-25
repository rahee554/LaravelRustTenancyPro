//! The engine stored with a tenant changes: every combination of the stored engine and the caller's
//! engine before and after, with the first pool leased or idle, and with or without a changed server
//! and a changed login.

use std::sync::Mutex;

use super::tests::{id, tenant};
use super::*;
use crate::secret::Secret;
use crate::tenant::Tenant;

/// The engine the tenant's connection is registered for; the framework's registry in miniature, where
/// a second registration of the same name replaces the first.
#[derive(Default)]
struct Registry(Mutex<Option<ConnectionEngine>>);

/// A caller on `engine` that registers in `registry`.
struct Caller<'a> {
    engine: ConnectionEngine,
    registry: &'a Registry,
}

impl ConnectionSink for Caller<'_> {
    fn register(&self, _name: &str, _tenant: &Tenant, _max: u32) {
        *self.registry.0.lock().unwrap() = Some(self.engine);
    }
    fn unregister(&self, _name: &str) {
        self.registry.0.lock().unwrap().take().expect("was open");
    }
    fn engine(&self) -> ConnectionEngine {
        self.engine
    }
}

fn every_stored() -> impl Iterator<Item = Option<ConnectionEngine>> {
    std::iter::once(None).chain(ConnectionEngine::ALL.iter().copied().map(Some))
}

/// One case: the stored engine and the caller's engine at the first and the second acquire.
#[derive(Clone, Copy, Debug)]
struct Case {
    stored: [Option<ConnectionEngine>; 2],
    caller: [ConnectionEngine; 2],
    leased: bool,
    /// The server changed too.
    moved: bool,
    /// The password changed too. Alone it never makes the caller wait, also under a lease.
    rotated: bool,
}

impl Case {
    /// What the second acquire must answer, from the rules in the module docs.
    fn expected(self) -> Result<(), PoolError> {
        let [before, now] = self.stored;
        let [first, second] = self.caller;
        let names_another = now.is_some_and(|engine| engine != second);
        if names_another || (before == now && first != second) {
            Err(PoolError::EngineMismatch)
        } else if self.leased && (before != now || self.moved) {
            Err(PoolError::SettingsChanged)
        } else {
            Ok(())
        }
    }

    fn check(self) {
        let registry = Registry::default();
        let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
        let callers = self.caller.map(|engine| Caller {
            engine,
            registry: &registry,
        });
        let open = || *registry.0.lock().unwrap();

        let mut record = tenant("a");
        record.database.engine = self.stored[0];
        let first = budget.acquire(&record, &callers[0]);
        if self.stored[0].is_some_and(|engine| engine != self.caller[0]) {
            assert_eq!(first.unwrap_err(), PoolError::EngineMismatch, "{self:?}");
            assert!(open().is_none() && !budget.is_open(&id("a")), "{self:?}");
            return;
        }
        // Not leased: the first lease ends here, not at the end of the case.
        let lease = self.leased.then_some(first.unwrap());

        record.database.engine = self.stored[1];
        if self.moved {
            record.database.host = "db2.internal".into();
        }
        if self.rotated {
            record.database.password = Secret::new("rotated-password");
        }
        let second = budget.acquire(&record, &callers[1]);
        assert_eq!(
            second.as_ref().map(|_| ()).map_err(Clone::clone),
            self.expected(),
            "{self:?}"
        );
        // One connection is open whatever happened: the caller's own engine when it got a lease,
        // the first one, untouched, when it was refused.
        let served = self.caller[usize::from(second.is_ok())];
        assert_eq!(open(), Some(served), "{self:?}");
        if second.is_ok() {
            assert!(self.stored[1].is_none_or(|e| e == served), "{self:?}");
        }
        drop((lease, second));
        assert_eq!(budget.leases(&id("a")), 0, "{self:?}");
    }
}

#[test]
fn a_pool_is_never_used_for_another_engine_after_a_change() {
    let mut cases = 0;
    for before in every_stored() {
        for now in every_stored() {
            for first in ConnectionEngine::ALL {
                for second in ConnectionEngine::ALL {
                    for bits in 0..8 {
                        let case = Case {
                            stored: [before, now],
                            caller: [*first, *second],
                            leased: bits & 1 != 0,
                            moved: bits & 2 != 0,
                            rotated: bits & 4 != 0,
                        };
                        case.check();
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 5 * 5 * 4 * 4 * 8);
}

/// The answer over HTTP: 503 while the old engine's work runs, never the new engine beside it.
#[test]
fn a_change_under_a_lease_is_a_temporary_refusal() {
    let registry = Registry::default();
    let caller = |engine| Caller {
        engine,
        registry: &registry,
    };
    let budget = PoolBudget::new(PoolLimits::new(3, 30, 10).unwrap());
    let mut record = tenant("a");
    let lease = budget
        .acquire(&record, &caller(ConnectionEngine::MySql))
        .unwrap();
    record.database.engine = Some(ConnectionEngine::Sqlite);
    let refused = budget
        .acquire(&record, &caller(ConnectionEngine::Sqlite))
        .unwrap_err();
    assert_eq!(refused, PoolError::SettingsChanged);
    assert_eq!(crate::middleware::RoutingError::Pool(refused).status(), 503);
    drop(lease);
    budget
        .acquire(&record, &caller(ConnectionEngine::Sqlite))
        .unwrap();
    assert_eq!(*registry.0.lock().unwrap(), Some(ConnectionEngine::Sqlite));
}
