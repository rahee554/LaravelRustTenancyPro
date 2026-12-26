//! [`MysqlBackend`]: the production [`TenancyBackend`], reading the central tables and each
//! database's `migrations` table.

use std::sync::Arc;

use laravel::db::Migrations;
use laravel_database::db::migrations::Migrator;

use crate::backend::{BackendResult, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::identity::{MarkAction, MarkState, admission};
use crate::laravel::ModuleMigrations;
use crate::modules::ModuleCatalog;
use crate::ops::admin::lookup;
use crate::plan::Target;
use crate::pool::ConnectionEngine;
use crate::seeding::ModuleSeeders;
use crate::tenant::TenantId;

use super::central::fail;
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
    fn serves(&self, engine: ConnectionEngine) -> bool {
        engine.is_mysql_family()
    }

    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async move {
            lookup::tenant_for_domain(&self.settings.central_connection, domain).await
        })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async move { lookup::tenant_ids(&self.settings.central_connection).await })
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
            let config = self.config_for(target, 1).await?;
            let config = crate::ops::bounded::bounded(config, crate::ops::bounded::CONSOLE);
            let conn = laravel::db::manager()
                .connect(config)
                .map_err(|e| fail("opening the database connection failed", e))?;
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
            crate::moves::guard::refuse_target(target).await?;
            let set = self.set_for(target).await?;
            let config = self
                .config_for(target, self.settings.tenant_max_connections.max(2))
                .await?;
            run_locked(target, config, &set, pending).await
        })
    }

    fn database_mark<'a>(
        &'a self,
        tenant: &'a TenantId,
        action: MarkAction,
    ) -> BoxFuture<'a, BackendResult<MarkState>> {
        Box::pin(async move {
            let tenant = self.tenant(tenant.as_str()).await?;
            if tenant.is_shared() {
                return Ok(MarkState::Unsupported);
            }
            let config = self.tenant_config(&tenant, 1).await?;
            admission::mark_over(config, &tenant.id, &tenant.database, action).await
        })
    }
}
