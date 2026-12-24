//! [`MysqlTenancy`]: the whole MySQL stack built in one call and registered in one call.

use std::sync::Arc;

use laravel::container::Registrar;

use crate::backend::TenancyBackend;
use crate::commands::{ServerDirectory, TenantModuleStore};
use crate::laravel::ModuleMigrations;
use crate::modules::ModuleCatalog;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::TenantConnections;
use crate::ops::delete::{DeletionSchedule, SqlDeletionSchedule};
use crate::queue::TenantLoader;
use crate::seeding::{ModuleSeeders, SeedLedger};

use super::admin::MysqlTenantAdmin;
use super::backend::MysqlBackend;
use super::ledger::MysqlSeedLedger;
use super::loader::{MysqlTenantConnections, MysqlTenantLoader};
use super::settings::MysqlSettings;

/// Every MySQL port over one [`MysqlSettings`]. Cloning shares the same parts.
#[derive(Clone)]
pub struct MysqlTenancy {
    backend: Arc<MysqlBackend>,
    loader: Arc<MysqlTenantLoader>,
    admin: Arc<MysqlTenantAdmin>,
    connections: Arc<MysqlTenantConnections>,
    ledger: Arc<MysqlSeedLedger>,
    deletions: Arc<SqlDeletionSchedule>,
    seeders: ModuleSeeders,
}

impl MysqlTenancy {
    /// Builds the stack. No database is used until a port is called.
    pub fn new(
        settings: MysqlSettings,
        catalog: ModuleCatalog,
        modules: ModuleMigrations,
        seeders: ModuleSeeders,
    ) -> Self {
        let settings = Arc::new(settings);
        let backend = Arc::new(MysqlBackend::new(
            settings.clone(),
            Arc::new(catalog),
            Arc::new(modules),
            Arc::new(seeders.clone()),
        ));
        Self {
            deletions: Arc::new(SqlDeletionSchedule::new(
                settings.central_connection.as_str(),
            )),
            admin: Arc::new(MysqlTenantAdmin::new(settings.clone(), backend.clone())),
            loader: Arc::new(MysqlTenantLoader::new(settings.clone())),
            connections: Arc::new(MysqlTenantConnections::new(settings.clone())),
            ledger: Arc::new(MysqlSeedLedger::new(settings)),
            backend,
            seeders,
        }
    }

    /// The backend, for `InitializeTenancy`.
    pub fn backend(&self) -> Arc<MysqlBackend> {
        self.backend.clone()
    }

    /// The tenant loader, for `InitializeTenancy` and `TenantJobRuntime`.
    pub fn loader(&self) -> Arc<MysqlTenantLoader> {
        self.loader.clone()
    }

    /// Registers every port the crate's commands read from the container. Call it from
    /// `Application::with_services`.
    pub fn register(&self, app: &mut Registrar) {
        app.instance_as::<dyn TenancyBackend>(self.backend.clone());
        app.instance_as::<dyn TenantModuleStore>(self.backend.clone());
        app.instance_as::<dyn TenantAdmin>(self.admin.clone());
        app.instance_as::<dyn ServerDirectory>(self.admin.clone());
        app.instance_as::<dyn TenantConnections>(self.connections.clone());
        app.instance_as::<dyn SeedLedger>(self.ledger.clone());
        app.instance_as::<dyn DeletionSchedule>(self.deletions.clone());
        app.instance_as::<dyn TenantLoader>(self.loader.clone());
        app.instance(self.seeders.clone());
    }
}

#[cfg(test)]
mod tests {
    use laravel::container::resolve;

    use super::*;
    use crate::mysql::settings::test_settings;

    #[laravel::test]
    async fn one_call_registers_every_port() {
        let stack = MysqlTenancy::new(
            test_settings(),
            ModuleCatalog::new([]).expect("core only"),
            ModuleMigrations::new(),
            ModuleSeeders::new(),
        );
        let app = laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(move |app: &mut Registrar| stack.register(app))
            .create();
        app.scope(async || {
            resolve::<dyn TenancyBackend>().await.expect("backend");
            resolve::<dyn TenantModuleStore>()
                .await
                .expect("module store");
            resolve::<dyn TenantAdmin>().await.expect("admin");
            resolve::<dyn ServerDirectory>()
                .await
                .expect("server directory");
            resolve::<dyn TenantConnections>()
                .await
                .expect("connections");
            resolve::<dyn SeedLedger>().await.expect("seed ledger");
            resolve::<dyn DeletionSchedule>().await.expect("schedule");
            resolve::<dyn TenantLoader>().await.expect("loader");
            resolve::<ModuleSeeders>().await.expect("seeders");
        })
        .await;
    }
}
