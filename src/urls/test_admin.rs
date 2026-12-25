//! Test-only admin port over an in-memory `domains` table.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::backend::{BackendError, BoxFuture};
use crate::domain::Domain;
use crate::ops::admin::{DomainInsert, DomainSet, TenantAdmin, TenantSummary};
use crate::tenant::{DatabaseName, TenantId};

pub(crate) const CENTRAL: &str = "central.test";

pub(crate) struct FakeAdmin {
    tenants: Mutex<BTreeMap<String, DomainSet>>,
}

impl FakeAdmin {
    /// `acme` (`www.acme.test`, primary `shop.acme.test`) and `globex` (`globex.test`).
    pub(crate) fn two_tenants() -> Self {
        let acme = DomainSet {
            all: vec!["shop.acme.test".into(), "www.acme.test".into()],
            primary: Some("shop.acme.test".into()),
        };
        let globex = DomainSet {
            all: vec!["globex.test".into()],
            primary: None,
        };
        Self {
            tenants: Mutex::new(BTreeMap::from([
                ("acme".to_owned(), acme),
                ("globex".to_owned(), globex),
            ])),
        }
    }

    pub(crate) fn set(&self, id: &str) -> Option<DomainSet> {
        self.tenants.lock().expect("lock").get(id).cloned()
    }
}

type Done<'a, T> = BoxFuture<'a, Result<T, BackendError>>;

impl TenantAdmin for FakeAdmin {
    fn central_database(&self) -> &str {
        "central_db"
    }

    fn is_central_domain(&self, domain: &Domain) -> bool {
        domain.as_str() == CENTRAL
    }

    fn list(&self) -> Done<'_, Vec<TenantSummary>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn find<'a>(&'a self, _id: &'a TenantId) -> Done<'a, Option<TenantSummary>> {
        Box::pin(async { Ok(None) })
    }

    fn drop_tenant<'a>(&'a self, _id: &'a TenantId, _db: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }

    fn tenant_domains<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<DomainSet>> {
        Box::pin(async move { Ok(self.set(id.as_str())) })
    }

    fn insert_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, DomainInsert> {
        Box::pin(async move {
            let mut tenants = self.tenants.lock().expect("lock");
            let owner = tenants
                .iter()
                .find(|(_, set)| set.all.iter().any(|d| d == domain.as_str()))
                .map(|(owner, _)| owner.clone());
            match owner {
                Some(owner) if owner == id.as_str() => Ok(DomainInsert::AlreadyOwn),
                Some(_) => Ok(DomainInsert::Taken),
                None => {
                    let set = tenants.entry(id.as_str().to_owned()).or_default();
                    set.all.push(domain.as_str().to_owned());
                    Ok(DomainInsert::Added)
                }
            }
        })
    }

    fn delete_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(async move {
            let mut tenants = self.tenants.lock().expect("lock");
            let Some(set) = tenants.get_mut(id.as_str()) else {
                return Ok(false);
            };
            let before = set.all.len();
            set.all.retain(|d| d != domain.as_str());
            if set.primary.as_deref() == Some(domain.as_str()) {
                set.primary = None;
            }
            Ok(set.all.len() != before)
        })
    }

    fn set_primary_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(async move {
            let mut tenants = self.tenants.lock().expect("lock");
            let Some(set) = tenants.get_mut(id.as_str()) else {
                return Ok(false);
            };
            let found = set.all.iter().any(|d| d == domain.as_str());
            if found {
                set.primary = Some(domain.as_str().to_owned());
            }
            Ok(found)
        })
    }
}
