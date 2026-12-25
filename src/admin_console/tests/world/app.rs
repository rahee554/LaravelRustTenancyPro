//! The made-up application: its providers and its central database.

use std::sync::Arc;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

use super::World;
use crate::TenancyServiceProvider;
use crate::admin_console::tests::{APP_KEY, CENTRAL, Scratch, admin};
use crate::backend::TenancyBackend;
use crate::config::TenancyConfig;
use crate::middleware::{InitializeTenancy, TenantConnection, TenantEngine};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::TenantConnections;
use crate::queue::TenantLoader;
use crate::resolver::{self, ResolverKind};
use crate::sqlite::SqliteDirectory;
use crate::tenant_folder::TenantFolders;

/// Registers the world as the application's engine, loader, backend and tenant folders.
struct Provider(World);

impl ServiceProvider for Provider {
    fn register(&self, app: &mut Registrar) {
        let directory = SqliteDirectory::new(&self.0.base).expect("a directory");
        app.instance(TenantEngine::sqlite(directory));
        app.instance(TenantFolders::new(self.0.base.clone()));
        let world = Arc::new(self.0.clone());
        app.instance_as::<dyn TenantLoader>(world.clone());
        app.instance_as::<dyn TenancyBackend>(world.clone());
        app.instance_as::<dyn TenantConnections>(world.clone());
        if self.0.admin {
            app.instance_as::<dyn TenantAdmin>(world);
        }
    }
}

/// Tenancy in front of the application's routes, over the made-up tenants.
fn tenancy(world: &World) -> TenancyServiceProvider {
    if !world.http {
        return TenancyServiceProvider::new();
    }
    let registry = Arc::new(world.clone());
    let resolver = resolver::build(ResolverKind::Domain, "X-Tenant");
    let step = InitializeTenancy::new(resolver, registry.clone(), registry, "X-Tenant");
    let files = SqliteDirectory::new(&world.base).expect("a directory");
    let connection = TenantConnection::from_config(&TenancyConfig::default())
        .expect("limits")
        .with_sqlite_directory(files);
    TenancyServiceProvider::new().with_http(step, connection)
}

impl Scratch {
    /// Both providers and the made-up application.
    pub(in crate::admin_console::tests) fn app_with_world(
        &self,
        env: &[(&str, &str)],
        world: &World,
    ) -> Application {
        let file = self.0.join("central.sqlite");
        let world = world.clone();
        let mut builder = Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SESSION_DRIVER", "database")
            .with_env("APP_KEY", APP_KEY)
            .with_middleware(|middleware, _| {
                middleware.trust_proxies(["10.0.0.5"]);
            });
        for (key, value) in env {
            builder = builder.with_env(*key, *value);
        }
        builder
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&file).create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config.database.connections.insert(CENTRAL.into(), central);
                config.database.default = CENTRAL.into();
            })
            .with_providers(move |providers| {
                providers.add(tenancy(&world));
                providers.add(admin());
                providers.add(Provider(world));
            })
            .create()
    }
}
