//! [`MysqlTenantAdmin`]: the production [`TenantAdmin`] over the central tables.

mod db_users;
mod domains;
mod endpoint;
mod finish;
mod guard;
mod list;
mod mark;
mod moves;
mod pending;
mod plan;
mod remove;
mod servers;
mod steps;
mod target;
mod unfinished;

use std::sync::Arc;

use crate::backend::{BackendError, BoxFuture};
use crate::domain::Domain;
use crate::ops::admin::{DomainInsert, DomainSet, DueDrop, NewTenant, TenantAdmin, TenantSummary};
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, TenantId};

use super::backend::MysqlBackend;
use super::central::connection;
use super::settings::{MysqlSettings, with_stored_login};

pub(super) use db_users::MysqlDbAccounts;
pub(super) use moves::MysqlMoveServer;
pub(super) use pending::MysqlPendingEngine;

/// Creates and drops tenants: the `tenants` and `domains` rows and, in dedicated mode, the tenant's
/// database and (opt in) its limited user. `ops::admin::create_tenant` drives the steps in the
/// ADR-0008 order; this type implements one step per method.
///
/// - **Dedicated** (default): reserve the row, `CREATE DATABASE`, run the tenant migrations,
///   then (opt in) create a user limited to that database (ADR-0005) and clear the marker.
/// - **Default mode** (ADR-0006, only when the policy enables it): rows only; the database and
///   migration steps do nothing, and no user is made.
/// - Uniqueness of id, domain and database is enforced by the table keys, not by a check.
/// - Drop removes the database (and the generated user), then the record, under a row lock.
/// - The admin login stored in the Admin Console, when there is one, takes the place of the
///   configured admin connection (`src/root_login.rs`).
/// - Every database and account statement runs on the tenant's own server: the admin
///   connection's, or a trusted server of the registry. Any other is refused at create and at drop
///   (review H1).
pub struct MysqlTenantAdmin {
    settings: Arc<MysqlSettings>,
    backend: Arc<MysqlBackend>,
}

impl MysqlTenantAdmin {
    /// An admin for `settings`; `backend` runs the tenant migrations of a new tenant.
    pub fn new(settings: Arc<MysqlSettings>, backend: Arc<MysqlBackend>) -> Self {
        Self { settings, backend }
    }
}

type Done<'a, T = ()> = BoxFuture<'a, Result<T, BackendError>>;

impl TenantAdmin for MysqlTenantAdmin {
    fn central_database(&self) -> &str {
        &self.settings.central_database
    }

    fn serves(&self, engine: ConnectionEngine) -> bool {
        engine.is_mysql_family()
    }

    fn list(&self) -> Done<'_, Vec<TenantSummary>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            list::all(&conn, &self.settings).await
        })
    }

    fn find<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<TenantSummary>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            list::one(&conn, &self.settings, id.as_str()).await
        })
    }

    fn tenant_domains<'a>(&'a self, id: &'a TenantId) -> Done<'a, Option<DomainSet>> {
        Box::pin(domains::list(&self.settings, id))
    }

    fn insert_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, DomainInsert> {
        Box::pin(domains::insert(&self.settings, id, domain))
    }

    fn delete_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(domains::delete(&self.settings, id, domain))
    }

    fn set_primary_domain<'a>(&'a self, id: &'a TenantId, domain: &'a Domain) -> Done<'a, bool> {
        Box::pin(domains::set_primary(&self.settings, id, domain))
    }

    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            steps::reserve(&settings, tenant).await
        })
    }

    fn provisioning<'a>(&'a self, id: &'a TenantId) -> Done<'a, bool> {
        Box::pin(steps::provisioning(&self.settings, id))
    }

    fn database_exists<'a>(&'a self, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            steps::database_exists(&settings, database).await
        })
    }

    fn owns_database<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            guard::owns_database(&settings, id, database).await
        })
    }

    fn is_central_domain(&self, domain: &Domain) -> bool {
        self.settings.central_domains.is_central(domain)
    }

    fn create_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            steps::create_database(&settings, tenant).await
        })
    }

    fn adopt_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            steps::adopt_database(&settings, tenant).await
        })
    }

    fn migrate_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(steps::migrate_database(
            &self.backend,
            &self.settings,
            tenant,
        ))
    }

    fn finish_create<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            finish::finish_create(&settings, id).await
        })
    }

    fn drop_database<'a>(&'a self, database: &'a DatabaseName) -> Done<'a> {
        Box::pin(async move {
            let settings = with_stored_login(&self.settings).await?;
            steps::drop_database(&settings, database).await
        })
    }

    fn release<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(steps::release(&self.settings, id))
    }

    fn drop_tenant<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(async move {
            crate::moves::guard::refuse_drop(id).await?;
            let settings = with_stored_login(&self.settings).await?;
            remove::drop_tenant(&settings, id, database).await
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
            let settings = with_stored_login(&self.settings).await?;
            remove::drop_due_tenant(&settings, id, database, now).await
        })
    }
}
