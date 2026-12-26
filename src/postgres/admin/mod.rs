//! [`PostgresTenantAdmin`]: the package's [`TenantAdmin`] for PostgreSQL tenant databases
//! (ADR-0015). Each tenant gets a database of its own and a login role of its own.
//!
//! The central tables may be on any engine. An application that also has tenants on other engines
//! gives this admin the other one ([`PostgresTenancy::in_front_of`]): the engine stored with a
//! tenant decides who handles it, and a new tenant goes to the application's default engine.

mod create;
mod drop;
mod finish;
mod isolate;
mod login;
mod mark;
mod moves;
mod roles;
mod rollback;
mod route;
mod rows;
mod server;
mod settings;
mod wiring;

use std::sync::Arc;

use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::domain::Domain;
use crate::laravel::ModuleMigrations;
use crate::modules::ModuleCatalog;
use crate::ops::admin::rows as shared;
use crate::ops::admin::{DomainInsert, DomainSet, DueDrop, NewTenant, TenantAdmin, TenantSummary};
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, TenantId};

pub use settings::PostgresAdminSettings;
pub use wiring::{OtherStack, PostgresTenancy};

use route::{default_is_postgres, is_postgres};
use rows::Stored;

/// Creates and drops PostgreSQL tenants. Build it with [`PostgresTenancy`].
pub struct PostgresTenantAdmin {
    settings: Arc<PostgresAdminSettings>,
    catalog: Arc<ModuleCatalog>,
    modules: Arc<ModuleMigrations>,
    other: Option<Arc<dyn TenantAdmin>>,
}

/// Who handles a tenant.
enum Owner {
    /// This admin, with the tenant's stored row.
    Mine(Stored),
    /// The other engines' admin.
    Theirs(Arc<dyn TenantAdmin>),
}

impl PostgresTenantAdmin {
    /// This admin with the login to use now (`src/root_login.rs`).
    async fn current(&self) -> BackendResult<Self> {
        Ok(Self {
            settings: Arc::new(self.settings.with_stored_login().await?),
            catalog: self.catalog.clone(),
            modules: self.modules.clone(),
            other: self.other.clone(),
        })
    }

    fn central(&self) -> &str {
        &self.settings.central_connection
    }

    fn other(&self) -> Option<&dyn TenantAdmin> {
        self.other.as_deref()
    }

    /// Who handles the tenant whose `column` holds `value`. Only the engine is read here: the
    /// other columns are read for PostgreSQL rows alone, because another engine's admin may
    /// store its own values in them.
    async fn route(
        &self,
        column: &'static str,
        value: &str,
    ) -> BackendResult<Option<Arc<dyn TenantAdmin>>> {
        let engine = rows::engine_of(self.central(), column, value).await?;
        if let Some(engine) = &engine
            && is_postgres(engine.as_deref(), default_is_postgres().await?)
        {
            return Ok(None);
        }
        if let Some(engine) = &engine
            && let Some(files) = route::sqlite_admin(self, engine.as_deref()).await?
        {
            return Ok(Some(files));
        }
        match (&self.other, engine) {
            (Some(other), _) => Ok(Some(other.clone())),
            (None, Some(_)) => Err(BackendError::new(
                "refusing: this tenant's database is not on PostgreSQL",
            )),
            (None, None) => Err(BackendError::new("refusing: no tenant row for this")),
        }
    }

    async fn by_id(&self, id: &TenantId) -> BackendResult<Owner> {
        if let Some(other) = self.route("id", id.as_str()).await? {
            return Ok(Owner::Theirs(other));
        }
        let row = rows::by_id(self.central(), id).await?;
        row.map(Owner::Mine).ok_or_else(gone)
    }

    async fn by_database(&self, database: &DatabaseName) -> BackendResult<Owner> {
        if let Some(other) = self.route("database", database.as_str()).await? {
            return Ok(Owner::Theirs(other));
        }
        let row = rows::by_database(self.central(), database).await?;
        row.map(Owner::Mine).ok_or_else(gone)
    }

    /// Whether no row of `id` is left and there is no other admin to ask.
    async fn nothing_left(&self, id: &TenantId) -> BackendResult<bool> {
        if self.other().is_some() {
            return Ok(false);
        }
        let engine = rows::engine_of(self.central(), "id", id.as_str()).await?;
        Ok(engine.is_none())
    }
}

fn gone() -> BackendError {
    BackendError::new("refusing: the tenant row is gone")
}

type Done<'a, T = ()> = BoxFuture<'a, Result<T, BackendError>>;

impl TenantAdmin for PostgresTenantAdmin {
    fn central_database(&self) -> &str {
        &self.settings.central_database
    }

    fn serves(&self, engine: ConnectionEngine) -> bool {
        engine == ConnectionEngine::Postgres
            || self.other().is_some_and(|o| o.serves(engine))
            || (engine == ConnectionEngine::Sqlite && route::has_sqlite(self))
    }

    fn is_central_domain(&self, domain: &Domain) -> bool {
        self.settings.central_domains.is_central(domain)
            || self.other().is_some_and(|o| o.is_central_domain(domain))
    }

    fn list(&self) -> Done<'_, Vec<TenantSummary>> {
        match self.other() {
            Some(other) => other.list(),
            None => Box::pin(shared::all(self.central())),
        }
    }

    fn find<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<TenantSummary>> {
        match self.other() {
            Some(other) => other.find(id),
            None => Box::pin(shared::one(self.central(), id)),
        }
    }

    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            match self.other() {
                Some(other) if !default_is_postgres().await? => other.reserve(tenant).await,
                _ => create::reserve(&self.current().await?, tenant).await,
            }
        })
    }

    fn provisioning<'a>(&'a self, id: &'a TenantId) -> Done<'a, bool> {
        Box::pin(async move {
            // Another engine's admin reads its own marker. A missing row goes to it too.
            if self.other().is_some()
                && let Some(other) = self.route("id", id.as_str()).await?
            {
                return other.provisioning(id).await;
            }
            shared::provisioning(self.central(), id).await
        })
    }

    fn owns_database<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            match self.by_id(id).await? {
                Owner::Mine(row) => {
                    create::owns_database(&self.current().await?, &row, database).await
                }
                Owner::Theirs(other) => other.owns_database(id, database).await,
            }
        })
    }

    fn database_exists<'a>(&'a self, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            match self.by_database(database).await? {
                Owner::Mine(_) => create::database_exists(&self.current().await?, database).await,
                Owner::Theirs(other) => other.database_exists(database).await,
            }
        })
    }

    fn create_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            match self.by_id(&tenant.id).await? {
                Owner::Mine(row) => {
                    create::create_database(&self.current().await?, &row, &tenant.database).await
                }
                Owner::Theirs(other) => other.create_database(tenant).await,
            }
        })
    }

    fn adopt_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            match self.by_id(&tenant.id).await? {
                Owner::Mine(_) => Err(BackendError::new(
                    "refusing: PostgreSQL tenants take no pre-created database",
                )),
                Owner::Theirs(other) => other.adopt_database(tenant).await,
            }
        })
    }

    fn migrate_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            match self.by_id(&tenant.id).await? {
                Owner::Mine(row) => {
                    create::migrate_database(&self.current().await?, &row, &tenant.database).await
                }
                Owner::Theirs(other) => other.migrate_database(tenant).await,
            }
        })
    }

    fn finish_create<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(async move {
            match self.by_id(id).await? {
                Owner::Mine(row) => finish::finish_create(&self.current().await?, row).await,
                Owner::Theirs(other) => other.finish_create(id).await,
            }
        })
    }

    fn drop_database<'a>(&'a self, database: &'a DatabaseName) -> Done<'a> {
        Box::pin(async move {
            match self.by_database(database).await? {
                Owner::Mine(row) => {
                    rollback::drop_database(&self.current().await?, &row, database).await
                }
                Owner::Theirs(other) => other.drop_database(database).await,
            }
        })
    }

    fn release<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(async move {
            match self.by_id(id).await? {
                Owner::Mine(_) => shared::release(self.central(), id).await,
                Owner::Theirs(other) => other.release(id).await,
            }
        })
    }

    fn tenant_domains<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<DomainSet>> {
        match self.other() {
            Some(other) => other.tenant_domains(id),
            None => Box::pin(shared::domains(self.central(), id)),
        }
    }

    fn insert_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, DomainInsert> {
        match self.other() {
            Some(other) => other.insert_domain(id, domain),
            None => Box::pin(shared::insert_domain(self.central(), id, domain)),
        }
    }

    fn delete_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        match self.other() {
            Some(other) => other.delete_domain(id, domain),
            None => Box::pin(shared::delete_domain(self.central(), id, domain)),
        }
    }

    fn set_primary_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        match self.other() {
            Some(other) => other.set_primary_domain(id, domain),
            None => Box::pin(shared::set_primary(self.central(), id, domain)),
        }
    }

    fn drop_tenant<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            if self.nothing_left(id).await? {
                return Ok(false);
            }
            match self.route("id", id.as_str()).await? {
                None => {
                    crate::moves::guard::refuse_drop(id).await?;
                    let done =
                        drop::drop_tenant(&self.current().await?, id, database, None).await?;
                    Ok(done == DueDrop::Dropped)
                }
                Some(other) => other.drop_tenant(id, database).await,
            }
        })
    }

    fn drop_due_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
        now: u64,
    ) -> Done<'a, DueDrop> {
        Box::pin(async move {
            if self.nothing_left(id).await? {
                return Ok(DueDrop::Gone);
            }
            match self.route("id", id.as_str()).await? {
                None => {
                    crate::moves::guard::refuse_drop(id).await?;
                    drop::drop_tenant(&self.current().await?, id, database, Some(now)).await
                }
                Some(other) => other.drop_due_tenant(id, database, now).await,
            }
        })
    }
}
