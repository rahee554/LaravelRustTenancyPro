//! Every answer a resolver, the domain table and the tenant list can give, through the real
//! resolution step and the real connection step.

use std::sync::Arc;

use super::*;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::domain::Domain;
use crate::fake_backend::FakeBackend;
use crate::middleware::TenantContext;
use crate::middleware::routing::{RoutingError, route};
use crate::pool::tests::{RecordingSink, tenant};
use crate::pool::{PoolBudget, PoolLimits};
use crate::resolver::{ResolveError, TenantKey};
use crate::tenant::{Tenant, TenantId, TenantStatus};

const STATUSES: [TenantStatus; 4] = [
    TenantStatus::Active,
    TenantStatus::Inactive,
    TenantStatus::Suspended,
    TenantStatus::Blocked,
];

/// What the resolver says; the table of domains is asked for the last three.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Refused,
    Nothing,
    Id,
    Domain,
    UnownedDomain,
    /// Its owner in the table is no valid tenant id.
    BrokenDomain,
}

const KEYS: [Key; 6] = [
    Key::Refused,
    Key::Nothing,
    Key::Id,
    Key::Domain,
    Key::UnownedDomain,
    Key::BrokenDomain,
];

impl TenantResolver for Key {
    fn resolve(&self, _: &RequestParts) -> Result<Option<TenantKey>, ResolveError> {
        let host = match self {
            Self::Refused => return Err(ResolveError::Reserved),
            Self::Nothing => return Ok(None),
            Self::Id => {
                let id = TenantId::new("acme").expect("valid id");
                return Ok(Some(TenantKey::Id(id)));
            }
            Self::Domain => "acme.example.test",
            Self::UnownedDomain => "other.example.test",
            Self::BrokenDomain => "broken.example.test",
        };
        Ok(Some(TenantKey::Domain(
            Domain::parse(host).expect("valid host"),
        )))
    }
}

/// What the tenant list says when it is asked for `acme`.
#[derive(Clone, Copy, Debug)]
enum Record {
    Failed,
    Missing,
    Found(&'static str, TenantStatus),
}

impl TenantLoader for Record {
    fn load<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<Tenant>>> {
        Box::pin(async move {
            match *self {
                Self::Failed => Err(BackendError::new("down")),
                Self::Missing => Ok(None),
                Self::Found(id, status) => Ok(Some(Tenant {
                    status,
                    ..tenant(id)
                })),
            }
        })
    }
}

fn expected(key: Key, record: Record) -> Result<(), ResolveRequestError> {
    match (key, record) {
        (Key::Refused, _) => Err(ResolveRequestError::Refused),
        (Key::Nothing | Key::UnownedDomain, _) => Err(ResolveRequestError::Unknown),
        (Key::BrokenDomain, _) | (_, Record::Failed) => Err(ResolveRequestError::Lookup),
        (_, Record::Found("acme", TenantStatus::Active)) => Ok(()),
        (_, Record::Found("acme", _)) => Err(ResolveRequestError::NotServable),
        (_, Record::Missing | Record::Found(..)) => Err(ResolveRequestError::Unknown),
    }
}

#[laravel::test]
async fn only_an_active_tenant_found_under_its_own_id_gets_a_connection() {
    let backend = FakeBackend::default()
        .tenant("acme", "acme.example.test", &[], &[])
        .tenant("Not Valid", "broken.example.test", &[], &[]);
    let mut records = vec![Record::Failed, Record::Missing];
    for id in ["acme", "globex"] {
        records.extend(STATUSES.map(|status| Record::Found(id, status)));
    }
    let mut served = 0;
    for key in KEYS {
        for record in &records {
            let parts = RequestParts::default();
            let found = resolve_request(&key, &backend, record, &parts).await;
            let outcome = found.as_ref().map(|_| ()).map_err(|err| *err);
            assert_eq!(outcome, expected(key, *record), "{key:?} {record:?}");

            // Without a tenant the connection step has nothing to fall back to.
            let pools = PoolBudget::new(PoolLimits::new(1, 1, 1).expect("valid limits"));
            let sink = RecordingSink::default();
            let lease = route(found.as_ref().ok(), &pools, &sink);
            match lease {
                Ok(lease) => {
                    assert!(outcome.is_ok());
                    assert_eq!(lease.connection_name(), "tenant:acme");
                    served += 1;
                }
                Err(err) => {
                    assert!(outcome.is_err() && err == RoutingError::MissingTenant);
                    assert!(sink.events.lock().expect("not poisoned").is_empty());
                }
            }
        }
    }
    assert_eq!(served, 2, "by id and by domain");
}

/// The connection step checks the status itself: the resolver step can be the application's own.
#[test]
fn the_connection_step_refuses_every_status_but_active() {
    let pools = PoolBudget::new(PoolLimits::new(1, 1, 1).expect("valid limits"));
    for status in STATUSES {
        let context = TenantContext::new(Arc::new(Tenant {
            status,
            ..tenant("acme")
        }));
        let lease = route(Some(&context), &pools, &RecordingSink::default());
        assert_eq!(lease.is_ok(), status == TenantStatus::Active);
        drop(lease);
        if status != TenantStatus::Active {
            assert_eq!(
                route(Some(&context), &pools, &RecordingSink::default()).err(),
                Some(RoutingError::NotServable(status))
            );
        }
    }
}
