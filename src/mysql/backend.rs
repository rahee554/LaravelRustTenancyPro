//! [`MysqlBackend`]: the production [`TenancyBackend`], reading the central tables and each
//! database's `migrations` table.

use std::sync::Arc;

use laravel::db::Migrations;
use laravel_database::db::migrations::Migrator;

use crate::backend::{BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::laravel::ModuleMigrations;
use crate::modules::ModuleCatalog;
use crate::plan::Target;
use crate::seeding::ModuleSeeders;

use super::central::{connection, fail};
use super::migrate::run_locked;
use super::schema::central_schema;
use super::settings::MysqlSettings;
use super::targets::names;

/// Reads and migrates the central database and every tenant database over the framework's
/// connections. Every method must run inside the application.
///
/// - Central migrations come from the package's own set, tenant migrations from `modules`, built
///   per tenant from its enabled modules (D-001, D-005). The two are never mixed.
/// - Only [`apply_migrations`](TenancyBackend::apply_migrations) writes.
pub struct MysqlBackend {
    pub(super) settings: Arc<MysqlSettings>,
    pub(super) catalog: Arc<ModuleCatalog>,
    pub(super) central: Migrations,
    pub(super) modules: Arc<ModuleMigrations>,
    pub(super) seeders: Arc<ModuleSeeders>,
}

impl MysqlBackend {
    /// A backend for `settings`, the module `catalog`, the tenant migrations of each module and
    /// the module seeders (used to report pending seeders).
    pub fn new(
        settings: Arc<MysqlSettings>,
        catalog: Arc<ModuleCatalog>,
        modules: Arc<ModuleMigrations>,
        seeders: Arc<ModuleSeeders>,
    ) -> Self {
        Self {
            settings,
            catalog,
            central: central_schema(),
            modules,
            seeders,
        }
    }
}

impl TenancyBackend for MysqlBackend {
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            conn.query("SELECT tenant_id FROM domains WHERE domain = ?")
                .bind(domain.as_str())
                .use_write_connection()
                .scalar::<String>()
                .await
                .map_err(|e| fail("looking up the domain failed", e))
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let conn = connection(&self.settings.central_connection)?;
            let rows = conn
                .query("SELECT id FROM tenants ORDER BY id")
                .use_write_connection()
                .select()
                .await
                .map_err(|e| fail("listing tenants failed", e))?;
            rows.iter()
                .map(|r| r.try_get::<String>("id"))
                .collect::<laravel::Result<Vec<_>>>()
                .map_err(|e| fail("listing tenants failed", e))
        })
    }

    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move { Ok(names(&self.set_for(target).await?)) })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            let set = self.set_for(target).await?;
            let conn = self.open(target, 1).await?;
            let ran = Migrator {
                connection: conn.clone(),
                migrations: &set,
            }
            .ran()
            .await;
            conn.close().await;
            let ran = ran.map_err(|e| fail("reading recorded migrations failed", e))?;
            Ok(ran.into_iter().map(|r| r.name).collect())
        })
    }

    fn pending_seeders<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move { self.pending_seeders_for(target).await })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            let set = self.set_for(target).await?;
            let config = self
                .config_for(target, self.settings.tenant_max_connections.max(2))
                .await?;
            run_locked(target, config, &set, pending).await
        })
    }
}
