//! [`SqliteTenantAdmin`]: creates and drops tenants whose databases are SQLite files, and manages
//! their domains, for an application that registers no [`TenantAdmin`] of its own.
//! `TenancyModules::with_backend` registers it; the Admin Console makes one where nobody did.
//!
//! It needs nothing new from the application. The files live in the directory of the registered
//! `TenantEngine`, the tenant migrations are those of the registered [`TenancyBackend`], and the
//! central rows are the package's own `tenants` and `domains` tables on the central connection, on
//! any engine. No user name or password exists for such a database, and none is stored.
//!
//! Every error text here is fixed. What the backend says about a migration is passed on.

mod domains;
mod drop;
mod files;
mod mark;
mod rows;

use std::sync::Arc;

use laravel::container::Inject;

use crate::backend::{BackendError, BackendResult, BoxFuture, TenancyBackend};
use crate::domain::{CentralDomains, Domain};
use crate::middleware::{TenantEngine, registered_engines};
use crate::ops::admin::{DomainInsert, DomainSet, DueDrop, NewTenant, TenantAdmin, TenantSummary};
use crate::ops::pending_of;
use crate::plan::Target;
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, TenantId};

use super::SqliteDirectory;
use super::dropping::recover;

/// Where the files are and what migrates them.
enum Source {
    /// These.
    Given(Arc<SqliteDirectory>, Inject<dyn TenancyBackend>),
    /// What the application registered, looked up at each call: the engine may be registered after
    /// this admin.
    Registered,
}

pub(crate) struct SqliteTenantAdmin {
    source: Source,
    /// The central connection; the application's default one when `None`.
    connection: Option<String>,
    central_domains: CentralDomains,
}

impl SqliteTenantAdmin {
    #[cfg(any(feature = "admin-console", feature = "postgres"))]
    pub(crate) fn new(
        directory: Arc<SqliteDirectory>,
        backend: Inject<dyn TenancyBackend>,
    ) -> Self {
        Self {
            source: Source::Given(directory, backend),
            connection: None,
            central_domains: CentralDomains::default(),
        }
    }

    /// The admin of an application whose default engine is SQLite.
    pub(crate) fn registered(connection: Option<String>, central_domains: CentralDomains) -> Self {
        Self {
            source: Source::Registered,
            connection,
            central_domains,
        }
    }

    /// The central connection's name.
    fn on(&self) -> String {
        self.connection
            .clone()
            .unwrap_or_else(|| laravel::config().database.default.clone())
    }

    async fn directory(&self) -> BackendResult<Arc<SqliteDirectory>> {
        if let Source::Given(directory, _) = &self.source {
            return Ok(directory.clone());
        }
        let engines = registered_engines()
            .await
            .map_err(|error| BackendError::new(error.to_string()))?;
        match engines.as_ref().map(|engines| engines.default_engine()) {
            Some(TenantEngine::Sqlite(directory)) => Ok(directory.clone()),
            Some(_) => Err(BackendError::new(
                "refusing: new tenants of this application are not SQLite files; register a \
                 TenantAdmin for their engine (MysqlTenancy and PostgresTenancy do)",
            )),
            None => Err(BackendError::new(
                "refusing: no TenantEngine is registered; build the provider with \
                 TenancyServiceProvider::new().with_http(..)",
            )),
        }
    }

    async fn backend(&self) -> BackendResult<Inject<dyn TenancyBackend>> {
        match &self.source {
            Source::Given(_, backend) => Ok(backend.clone()),
            Source::Registered => laravel::resolve::<dyn TenancyBackend>()
                .await
                .map_err(|_| BackendError::new("no TenancyBackend is registered")),
        }
    }

    /// Refuses a file with another tenant's mark. A create that stopped before it wrote the mark left
    /// a file without one; that file is the tenant's own.
    async fn refuse_other(
        &self,
        directory: &Arc<SqliteDirectory>,
        id: &TenantId,
        database: &DatabaseName,
    ) -> BackendResult<()> {
        let unfinished =
            rows::provisioning(&self.on(), id).await? && files::made(directory, id, database)?;
        mark::refuse_other(directory, id, database, unfinished).await
    }

    /// The tenant whose row names `database`. The steps of ADR-0008 look at a database only after
    /// the row is reserved, and the file's place depends on the tenant.
    async fn owner(&self, database: &DatabaseName) -> BackendResult<TenantId> {
        rows::owner(&self.on(), database)
            .await?
            .ok_or_else(|| BackendError::new("refusing: no tenant row names this database"))
    }
}

type Done<'a, T = ()> = BoxFuture<'a, Result<T, BackendError>>;

impl TenantAdmin for SqliteTenantAdmin {
    /// It has no name that a tenant's could equal: creating a file never touches one that exists,
    /// and a drop compares the central database's file with the tenant's.
    fn central_database(&self) -> &str {
        ""
    }

    fn is_central_domain(&self, domain: &Domain) -> bool {
        self.central_domains.is_central(domain)
    }

    fn serves(&self, engine: ConnectionEngine) -> bool {
        engine == ConnectionEngine::Sqlite
    }

    fn list(&self) -> Done<'_, Vec<TenantSummary>> {
        Box::pin(async move { rows::all(&self.on()).await })
    }

    fn find<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<TenantSummary>> {
        Box::pin(async move { rows::one(&self.on(), id).await })
    }

    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            if tenant.host.is_some() || tenant.username.is_some() {
                return Err(BackendError::new(
                    "refusing: a SQLite tenant has no server and no user",
                ));
            }
            // From here on a file of this name is only made by this create.
            let directory = self.directory().await?;
            rows::reserve(&self.on(), tenant, || {
                files::forget_earlier(&directory, &tenant.id, &tenant.database)
            })
            .await
        })
    }

    fn provisioning<'a>(&'a self, id: &'a TenantId) -> Done<'a, bool> {
        Box::pin(async move { rows::provisioning(&self.on(), id).await })
    }

    fn owns_database<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            let directory = self.directory().await?;
            recover(&directory, id, database).await?;
            Ok(rows::provisioning(&self.on(), id).await?
                && rows::owner(&self.on(), database).await?.as_ref() == Some(id)
                && files::made(&directory, id, database)?)
        })
    }

    fn database_exists<'a>(&'a self, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            let id = self.owner(database).await?;
            let directory = self.directory().await?;
            recover(&directory, &id, database).await?;
            files::exists(&directory, &id, database)
        })
    }

    fn create_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(
            async move { files::create(&*self.directory().await?, &tenant.id, &tenant.database) },
        )
    }

    fn migrate_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            // Before the first migration, with the setting on or off.
            mark::write(&self.directory().await?, &tenant.id, &tenant.database).await?;
            let target = Target::Tenant(tenant.id.as_str().to_owned());
            let backend = self.backend().await?;
            let status = pending_of(&*backend, &target)
                .await
                .map_err(|e| BackendError::new(e.to_string()))?;
            if status.pending.is_empty() {
                return Ok(());
            }
            let apply = backend.apply_migrations(&target, &status.pending);
            crate::module_backend::during_create(apply).await
        })
    }

    fn finish_create<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(async move {
            let tenant = rows::one(&self.on(), id)
                .await?
                .ok_or_else(|| BackendError::new("the tenant row is gone"))?;
            let database = &tenant.database;
            let directory = self.directory().await?;
            let made = || files::made(&directory, id, database);
            rows::finish(&self.on(), id, made).await?;
            // A record that stays does no harm: `reserve` removes it before it could count again.
            let _ = files::forget_made(&directory, id, database);
            Ok(())
        })
    }

    fn drop_database<'a>(&'a self, database: &'a DatabaseName) -> Done<'a> {
        Box::pin(async move {
            let id = self.owner(database).await?;
            // Only a create that failed drops a file, never a finished tenant's, not even one that
            // another run of the same create finishes at this moment.
            let directory = self.directory().await?;
            let undo = || files::remove(&directory, &id, database);
            rows::while_unfinished(&self.on(), &id, undo).await
        })
    }

    fn release<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(async move { rows::release(&self.on(), id).await })
    }

    fn tenant_domains<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<DomainSet>> {
        Box::pin(async move { domains::all(&self.on(), id).await })
    }

    fn insert_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, DomainInsert> {
        Box::pin(async move { domains::insert(&self.on(), id, domain).await })
    }

    fn delete_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(async move { domains::delete(&self.on(), id, domain).await })
    }

    fn set_primary_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(async move { domains::set_primary(&self.on(), id, domain).await })
    }

    fn drop_tenant<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            crate::moves::guard::refuse_drop(id).await?;
            let directory = self.directory().await?;
            self.refuse_other(&directory, id, database).await?;
            let done = drop::drop_tenant(&self.on(), &directory, id, database, None).await?;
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
            crate::moves::guard::refuse_drop(id).await?;
            let directory = self.directory().await?;
            self.refuse_other(&directory, id, database).await?;
            drop::drop_tenant(&self.on(), &directory, id, database, Some(now)).await
        })
    }
}
