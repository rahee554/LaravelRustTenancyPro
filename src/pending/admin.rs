//! A [`TenantAdmin`] that gives one claimed database to the create steps of ADR-0008: "create the
//! database" adopts it, and every other step is the application's own.

use super::{PendingPool, PendingState};
use crate::backend::{BackendError, BoxFuture};
use crate::domain::Domain;
use crate::ops::admin::{DomainInsert, DomainSet, DueDrop, NewTenant, TenantAdmin, TenantSummary};
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, TenantId};

type Done<'a, T = ()> = BoxFuture<'a, Result<T, BackendError>>;

pub(super) struct PendingAdmin<'p> {
    inner: &'p dyn TenantAdmin,
    pool: &'p PendingPool,
    name: DatabaseName,
    id: TenantId,
}

impl<'p> PendingAdmin<'p> {
    pub(super) fn new(
        inner: &'p dyn TenantAdmin,
        pool: &'p PendingPool,
        name: DatabaseName,
        id: TenantId,
    ) -> Self {
        Self {
            inner,
            pool,
            name,
            id,
        }
    }
}

impl TenantAdmin for PendingAdmin<'_> {
    fn central_database(&self) -> &str {
        self.inner.central_database()
    }

    fn serves(&self, engine: ConnectionEngine) -> bool {
        self.inner.serves(engine)
    }

    fn is_central_domain(&self, domain: &Domain) -> bool {
        self.inner.is_central_domain(domain)
    }

    fn create<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        self.inner.create(tenant)
    }

    fn adopt_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        self.inner.adopt_database(tenant)
    }

    fn tenant_domains<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<DomainSet>> {
        self.inner.tenant_domains(id)
    }

    fn insert_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, DomainInsert> {
        self.inner.insert_domain(id, domain)
    }

    fn delete_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        self.inner.delete_domain(id, domain)
    }

    fn set_primary_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        self.inner.set_primary_domain(id, domain)
    }

    fn list(&self) -> Done<'_, Vec<TenantSummary>> {
        self.inner.list()
    }

    fn find<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<TenantSummary>> {
        self.inner.find(id)
    }

    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        self.inner.reserve(tenant)
    }

    fn provisioning<'a>(&'a self, id: &'a TenantId) -> Done<'a, bool> {
        self.inner.provisioning(id)
    }

    fn owns_database<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        self.inner.owns_database(id, database)
    }

    /// The claimed database counts as not there until the tenant row records it, so the create
    /// steps call [`create_database`](TenantAdmin::create_database), which adopts it.
    fn database_exists<'a>(&'a self, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            if database == &self.name && !self.inner.owns_database(&self.id, database).await? {
                return Ok(false);
            }
            self.inner.database_exists(database).await
        })
    }

    /// Adopts the claimed database, after the tenant row is reserved. Refused when the record is no
    /// longer claimed by this tenant, for example because `tenant:pending-clear` took it.
    fn create_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            if tenant.database != self.name {
                return self.inner.create_database(tenant).await;
            }
            let claimed = self.pool.store.list().await?.into_iter().any(|r| {
                r.name == self.name
                    && r.state == PendingState::Claimed
                    && r.claimed_by.as_ref() == Some(&tenant.id)
            });
            if !claimed {
                return Err(BackendError::new(
                    "the pre-created database is no longer claimed by this tenant; run the command again",
                ));
            }
            self.inner.adopt_database(tenant).await
        })
    }

    fn migrate_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        self.inner.migrate_database(tenant)
    }

    /// Removes the record first: a finished tenant can be activated, and a database that may have
    /// served a tenant must have no record.
    fn finish_create<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(async move {
            self.pool.store.delete(&self.name).await?;
            self.inner.finish_create(id).await
        })
    }

    fn drop_database<'a>(&'a self, database: &'a DatabaseName) -> Done<'a> {
        Box::pin(async move {
            self.inner.drop_database(database).await?;
            if database == &self.name {
                // A record left behind is removed by the next claim or `pending-clear`.
                let _ = self.pool.store.delete(&self.name).await;
            }
            Ok(())
        })
    }

    fn release<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        self.inner.release(id)
    }

    fn drop_tenant<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        self.inner.drop_tenant(id, database)
    }

    fn drop_due_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
        now: u64,
    ) -> Done<'a, DueDrop> {
        self.inner.drop_due_tenant(id, database, now)
    }
}

#[cfg(test)]
mod tests {
    /// A method this wrapper does not forward silently falls back to the trait's default, so every
    /// one the port declares must be here.
    #[test]
    fn every_method_of_the_port_is_forwarded() {
        let port = include_str!("../ops/admin/port.rs");
        let wrapper = include_str!("admin.rs");
        let declared = port
            .split("pub trait TenantAdmin")
            .nth(1)
            .and_then(|rest| rest.split("\n}").next())
            .expect("the trait is in port.rs");
        let names: Vec<&str> = declared
            .lines()
            .filter_map(|line| line.trim_start().strip_prefix("fn "))
            .filter_map(|rest| rest.split(['(', '<']).next())
            .collect();
        assert!(names.len() > 15, "{names:?}");
        for name in names {
            let forwarded = [format!("fn {name}("), format!("fn {name}<")];
            assert!(forwarded.iter().any(|f| wrapper.contains(f)), "{name}");
        }
    }
}
