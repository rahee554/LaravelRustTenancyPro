//! [`MysqlTenantAdmin`]: the production [`TenantAdmin`] over the central tables.

mod endpoint;
mod guard;
mod list;
mod plan;
mod remove;
mod servers;
mod steps;

use std::sync::Arc;

use crate::backend::{BackendError, BoxFuture};
use crate::domain::Domain;
use crate::ops::admin::{NewTenant, TenantAdmin, TenantSummary};
use crate::tenant::{DatabaseName, TenantId};

use super::backend::MysqlBackend;
use super::central::connection;
use super::settings::MysqlSettings;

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
/// - Every database and account statement runs on `admin_connection`, so a dedicated tenant must
///   live on that connection's server; any other is refused at create and at drop (review H1).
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

    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(steps::reserve(&self.settings, tenant))
    }

    fn provisioning<'a>(&'a self, id: &'a TenantId) -> Done<'a, bool> {
        Box::pin(steps::provisioning(&self.settings, id))
    }

    fn database_exists<'a>(&'a self, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(steps::database_exists(&self.settings, database))
    }

    fn owns_database<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a, bool> {
        Box::pin(guard::owns_database(&self.settings, id, database))
    }

    fn is_central_domain(&self, domain: &Domain) -> bool {
        self.settings.central_domains.is_central(domain)
    }

    fn create_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(steps::create_database(&self.settings, tenant))
    }

    fn migrate_database<'a>(&'a self, tenant: &'a NewTenant) -> Done<'a> {
        Box::pin(steps::migrate_database(
            &self.backend,
            &self.settings,
            tenant,
        ))
    }

    fn finish_create<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(steps::finish_create(&self.settings, id))
    }

    fn drop_database<'a>(&'a self, database: &'a DatabaseName) -> Done<'a> {
        Box::pin(steps::drop_database(&self.settings, database))
    }

    fn release<'a>(&'a self, id: &'a TenantId) -> Done<'a> {
        Box::pin(steps::release(&self.settings, id))
    }

    fn drop_tenant<'a>(&'a self, id: &'a TenantId, database: &'a DatabaseName) -> Done<'a> {
        Box::pin(remove::drop_tenant(&self.settings, id, database))
    }
}
