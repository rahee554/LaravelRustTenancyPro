//! [`SqliteTenantAdmin`]: creates and drops tenants whose databases are SQLite files, and manages
//! their domains, for an application that registers no [`TenantAdmin`] of its own.
//!
//! It needs nothing new from the application. The files live in the directory of the registered
//! `TenantEngine`, the tenant migrations are those of the registered [`TenancyBackend`], and the
//! central rows are the package's own `tenants` and `domains` tables on the default connection, on
//! any engine. No user name or password exists for such a database, and none is stored.
//!
//! Every error text here is fixed. What the backend says about a migration is passed on.

mod domains;
mod drop;
mod files;
mod rows;

use std::sync::Arc;

use laravel::container::Inject;

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::ops::admin::{DomainInsert, DomainSet, DueDrop, NewTenant, TenantAdmin, TenantSummary};
use crate::ops::pending_of;
use crate::plan::Target;
use crate::tenant::{DatabaseName, TenantId};

use super::SqliteDirectory;

pub(crate) struct SqliteTenantAdmin {
    directory: Arc<SqliteDirectory>,
    backend: Inject<dyn TenancyBackend>,
}

impl SqliteTenantAdmin {
    pub(crate) fn new(
        directory: Arc<SqliteDirectory>,
        backend: Inject<dyn TenancyBackend>,
    ) -> Self {
        Self { directory, backend }
    }

    /// The tenant whose row names `database`. The steps of ADR-0008 look at a database only after
    /// the row is reserved, and the file's place depends on the tenant.
    async fn owner(&self, database: &DatabaseName) -> BackendResult<TenantId> {
        rows::owner(database)
            .await?
            .ok_or_else(|| BackendError::new("refusing: no tenant row names this database"))
    }
}

type Done<'a, T = ()> = BoxFuture<'a, Result<T, BackendError>>;

impl TenantAdmin for SqliteTenantAdmin {
    /// The central database is no file of a tenant's name in a tenant's place, and creating a
    /// file never touches one that exists.
    fn central_database(&self) -> &str {
        ""
    }

    fn list(&self) -> Done<'_, Vec<TenantSummary>> {
        Box::pin(rows::all())
    }

    fn find<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<TenantSummary>> {
        Box::pin(rows::one(id))
    }

    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            if tenant.host.is_some() || tenant.username.is_some() {
                return Err(BackendError::new(
                    "refusing: a SQLite tenant has no server and no user",
                ));
            }
            // From here on a file of this name is only made by this create.
            rows::reserve(tenant, || {
                files::forget_made(&self.directory, &tenant.id, &tenant.database)
            })
            .await
        })
    }

    fn provisioning<'a>(&'a self, id: &'a TenantId) -> Done<'a, bool> {
        Box::pin(rows::provisioning(id))
    }

    fn owns_database<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            Ok(rows::provisioning(id).await?
                && rows::owner(database).await?.as_ref() == Some(id)
                && files::made(&self.directory, id, database)?)
        })
    }

    fn database_exists<'a>(&'a self, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            let id = self.owner(database).await?;
            files::exists(&self.directory, &id, database)
        })
    }

    fn create_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move { files::create(&self.directory, &tenant.id, &tenant.database) })
    }

    fn migrate_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            let target = Target::Tenant(tenant.id.as_str().to_owned());
            let status = pending_of(&*self.backend, &target)
                .await
                .map_err(|e| BackendError::new(e.to_string()))?;
            if status.pending.is_empty() {
                return Ok(());
            }
            let apply = self.backend.apply_migrations(&target, &status.pending);
            crate::module_backend::during_create(apply).await
        })
    }

    fn finish_create<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(async move {
            let tenant = rows::one(id)
                .await?
                .ok_or_else(|| BackendError::new("the tenant row is gone"))?;
            let database = &tenant.database;
            rows::finish(id, || files::made(&self.directory, id, database)).await?;
            // A record that stays does no harm: `reserve` removes it before it could count again.
            let _ = files::forget_made(&self.directory, id, database);
            Ok(())
        })
    }

    fn drop_database<'a>(&'a self, database: &'a DatabaseName) -> Done<'a> {
        Box::pin(async move {
            let id = self.owner(database).await?;
            // Only a create that failed drops a file, never a finished tenant's, not even one that
            // another run of the same create finishes at this moment.
            rows::while_unfinished(&id, || files::remove(&self.directory, &id, database)).await
        })
    }

    fn release<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(rows::release(id))
    }

    fn tenant_domains<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<DomainSet>> {
        Box::pin(domains::all(id))
    }

    fn insert_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, DomainInsert> {
        Box::pin(domains::insert(id, domain))
    }

    fn delete_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(domains::delete(id, domain))
    }

    fn set_primary_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(domains::set_primary(id, domain))
    }

    fn drop_tenant<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            let remove = || files::remove(&self.directory, id, database);
            let done = drop::drop_tenant(id, database, None, remove).await?;
            Ok(done == DueDrop::Dropped)
        })
    }

    fn drop_due_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
        now: u64,
    ) -> Done<'a, DueDrop> {
        Box::pin(async move {
            let remove = || files::remove(&self.directory, id, database);
            drop::drop_tenant(id, database, Some(now), remove).await
        })
    }
}
