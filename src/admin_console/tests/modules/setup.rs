//! The application the module tests run: three modules, their seeders and the made-up world.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::db::{self, Migrations, Values, col};
use laravel::foundation::ServiceProvider;

use super::super::world::World;
use super::super::{APP_KEY, CENTRAL, Scratch, admin, central};
use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::middleware::TenantEngine;
use crate::module_rules::Start;
use crate::module_store::TenancyModules;
use crate::module_types::{TenantType, TenantTypes};
use crate::modules::{ModuleCatalog, ModuleSpec};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::TenantConnections;
use crate::queue::TenantLoader;
use crate::seeding::{ModuleSeeders, SeedFuture, SeedTarget, SeederFn};
use crate::sqlite::SqliteDirectory;
use crate::tenant::{Tenant, TenantId, TenantStatus};
use crate::{ModuleMigrations, TenancyServiceProvider};

/// `sales` needs `stock`; `extra` needs nothing.
pub(in crate::admin_console::tests) fn catalog() -> ModuleCatalog {
    let spec = |key: &str| ModuleSpec::new(key).expect("a key");
    ModuleCatalog::new([
        spec("stock"),
        spec("sales").requires("stock").expect("a key"),
        spec("extra"),
    ])
    .expect("a catalog")
}

/// The same modules as a module file would give them: with labels, a rule for `sales`, and types.
fn typed_catalog() -> ModuleCatalog {
    let spec = |key: &str| ModuleSpec::new(key).expect("a key");
    let types = TenantTypes::new([
        ("shop", TenantType::new(["sales"]).label("Shop")),
        (
            "workshop",
            TenantType::new(["extra"]).label("Work & repair"),
        ),
    ]);
    ModuleCatalog::new([
        spec("stock").label("Stock"),
        spec("sales")
            .requires("stock")
            .expect("a key")
            .label("Sales")
            .start(Start::Default),
        spec("extra").label("Extra"),
    ])
    .and_then(|catalog| catalog.with_types(types?))
    .expect("a catalog")
}

/// The made-up loader, with the status the central row has now.
struct Registry(World);

impl TenantLoader for Registry {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            let row = central()
                .table("tenants")
                .select(["status"])
                .filter(col("id").eq(id.as_str()))
                .first::<(String,)>()
                .await
                .map_err(|_| BackendError::new("the registry"))?;
            let suspended = row.is_some_and(|(status,)| status == "suspended");
            Ok(self.0.load(id).await?.map(|mut tenant| {
                if suspended {
                    tenant.status = TenantStatus::Suspended;
                }
                tenant
            }))
        })
    }
}

/// A seeder that suspends `acme` after the one before it, while the file `marker` exists.
fn stock_seeder(marker: PathBuf) -> SeederFn {
    let write = seeder("stock@example.com", None);
    Arc::new(move |target: SeedTarget| -> SeedFuture {
        let (write, suspend) = (write.clone(), marker.exists());
        Box::pin(async move {
            write(target).await?;
            if suspend {
                central()
                    .table("tenants")
                    .filter(col("id").eq("acme"))
                    .update(Values::new().set("status", "suspended"))
                    .await
                    .map_err(|_| BackendError::new("an update"))?;
            }
            Ok(())
        })
    })
}

/// A seeder that writes one customer on the default connection, and fails while `marker` exists.
fn seeder(email: &'static str, marker: Option<PathBuf>) -> SeederFn {
    Arc::new(move |_: SeedTarget| -> SeedFuture {
        let marker = marker.clone();
        Box::pin(async move {
            if marker.is_some_and(|m| m.exists()) {
                return Err(BackendError::new("password=made-up-hunter2"));
            }
            let row = Values::new().set("name", "Seeded").set("email", email);
            db::table("customers")
                .insert(row)
                .await
                .map(drop)
                .map_err(|_| BackendError::new("an insert"))
        })
    })
}

fn modules(base: &Path, typed: bool) -> TenancyModules {
    let migrations = ModuleMigrations::new()
        .register("core", <Migrations as Default>::default)
        // Only their names are read: any set with names will do.
        .register("stock", crate::migrations::central_migrations)
        .register("sales", <Migrations as Default>::default)
        .register("extra", <Migrations as Default>::default);
    let seeders = ModuleSeeders::new()
        .register("stock", stock_seeder(base.join("suspend-acme")))
        .register(
            "sales",
            seeder("sales@example.com", Some(base.join("broken-seeder"))),
        );
    let catalog = if typed { typed_catalog() } else { catalog() };
    TenancyModules::new(catalog, migrations, seeders)
}

/// The application: its world, the backend that stands for its migrations, and whether it has types
/// of tenant.
struct Shop(World, Arc<dyn TenancyBackend>, bool);

impl ServiceProvider for Shop {
    fn register(&self, app: &mut Registrar) {
        let directory = SqliteDirectory::new(&self.0.base).expect("a directory");
        app.instance(TenantEngine::sqlite(directory));
        let world = Arc::new(self.0.clone());
        app.instance_as::<dyn TenantLoader>(Arc::new(Registry(self.0.clone())));
        app.instance_as::<dyn TenancyBackend>(self.1.clone());
        app.instance_as::<dyn TenantConnections>(world.clone());
        // With types the crate's own admin makes the tenants.
        if !self.2 {
            app.instance_as::<dyn TenantAdmin>(world);
        }
        modules(&self.0.base, self.2).register(app);
    }
}

/// The application with both providers, the made-up tenants and the modules.
pub(in crate::admin_console::tests) fn app(
    scratch: &Scratch,
    env: &[(&str, &str)],
    world: &World,
) -> Application {
    app_with(scratch, env, world, Arc::new(world.clone()))
}

/// [`app`] with types of tenant.
pub(in crate::admin_console::tests) fn app_typed(
    scratch: &Scratch,
    env: &[(&str, &str)],
    world: &World,
) -> Application {
    build(
        scratch,
        env,
        Shop(world.clone(), Arc::new(world.clone()), true),
    )
}

pub(in crate::admin_console::tests) fn app_with(
    scratch: &Scratch,
    env: &[(&str, &str)],
    world: &World,
    backend: Arc<dyn TenancyBackend>,
) -> Application {
    build(scratch, env, Shop(world.clone(), backend, false))
}

fn build(scratch: &Scratch, env: &[(&str, &str)], shop: Shop) -> Application {
    let file = scratch.0.join("central.sqlite");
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
            providers.add(TenancyServiceProvider::new());
            providers.add(admin());
            providers.add(shop);
        })
        .create()
}
