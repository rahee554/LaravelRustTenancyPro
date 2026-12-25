//! The example of `docs/MODULES.md` on SQLite tenants, with real files, and what the application's
//! own code can ask. The steps are in `tests/erp`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::context::add_hidden;
use laravel::db::{self, Connection};
use laravel::foundation::ServiceProvider;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::testing::prelude::*;

use crate as tp;
use crate::backend::{BoxFuture, TenancyBackend};
use crate::middleware::{TenantContext, TenantEngine};
use crate::module_file::AppModules;
use crate::module_store::{TenancyModules, current_modules, modules_of};
use crate::ops::admin::TenantAdmin;
use crate::queue::TENANT_MARKER;
use crate::sqlite::SqliteDirectory;
use crate::sqlite::admin::SqliteTenantAdmin;
use crate::visibility::ModuleGate;
use crate::{TenancyServiceProvider, TenantId};

#[path = "../../tests/erp/mod.rs"]
mod erp;

/// A folder with the central database and a folder for each tenant.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(format!("tp_erp_{process}_{n}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("tenants")).expect("a folder");
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Erp {
    tenants: PathBuf,
    modules: AppModules,
}

impl ServiceProvider for Erp {
    fn register(&self, app: &mut Registrar) {
        let directory = || SqliteDirectory::new(&self.tenants).expect("a directory");
        app.instance(TenantEngine::sqlite(directory()));
        TenancyModules::from(self.modules.clone())
            .with_backend()
            .register(app);
        let directory = Arc::new(directory());
        app.singleton_as(move |app| {
            let directory = directory.clone();
            async move {
                let backend = app.resolve::<dyn TenancyBackend>().await?;
                Ok(Arc::new(SqliteTenantAdmin::new(directory, backend.into()))
                    as Arc<dyn TenantAdmin>)
            }
        });
    }
}

impl Folder {
    /// The application, with one route for each of two modules. The header `shop` names the tenant.
    fn application(&self, modules: AppModules) -> Application {
        let file = self.0.join("central.sqlite");
        let tenants = self.0.join("tenants");
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SESSION_DRIVER", "database")
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&file).create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config
                    .database
                    .connections
                    .insert("central".into(), central);
                config.database.default = "central".into();
            })
            .with_providers(move |providers| {
                providers.add(TenancyServiceProvider::new());
                providers.add(Erp { tenants, modules });
            })
            .with_routing(|routing, _| {
                routing.routes(|route| {
                    route.middleware(NamedTenant).group(|route| {
                        for module in ["sales", "pharmacy"] {
                            let gate = ModuleGate::new(module).expect("a key");
                            route.middleware(gate).group(|route| {
                                route.get(&format!("/{module}"), || async { "open" });
                            });
                        }
                    });
                });
            })
            .create()
    }
}

/// Stands in for the tenant's middleware: the header `shop` is the tenant.
struct NamedTenant;

impl Middleware for NamedTenant {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let id = request.header("shop").map(ToString::to_string);
        if let Some(id) = id {
            let tenant = TenantContext::new(Arc::new(crate::pool::tests::tenant(&id)));
            request.extensions_mut().insert(tenant);
        }
        Ok(next.run(request).await)
    }
}

impl erp::Stage for Folder {
    fn app(&self, modules: AppModules) -> Application {
        self.application(modules)
    }

    fn tenant<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Connection> {
        let name = format!("{}{id}.sqlite", erp::PREFIX);
        let file = self.0.join("tenants").join(id).join("database").join(name);
        Box::pin(async move {
            let options = SqliteOptions::new().filename(&file);
            db::manager()
                .connect(ConnectionConfig::sqlite(options))
                .expect("the tenant's file")
        })
    }
}

#[laravel::test]
async fn the_example_works_from_the_first_tenant_to_a_removed_module() {
    erp::run(&Folder::new()).await;
}

/// `modules_of`, `current_modules` and `ModuleGate`, with the real store.
#[laravel::test]
async fn code_can_ask_which_modules_a_tenant_has() {
    let folder = Folder::new();
    let app = folder.application(erp::modules(erp::FILE, erp::migrations()));
    app.boot().await.expect("boots");
    for command in [
        "migrate --database=central",
        "tenant:create shop1 --domain=shop1.erp.test --type=shop",
    ] {
        app.command(command).await.assert_successful();
    }
    app.scope(async || {
        let id = TenantId::new("shop1").expect("an id");
        let modules = modules_of(&id).await.expect("reads");
        assert!(modules.allows("sales") && modules.allows("inventory") && modules.allows("core"));
        assert!(!modules.allows("pharmacy") && !modules.allows("no-such-module"));
        // Nobody to ask about: an error, never an empty answer.
        let ghost = TenantId::new("ghost").expect("an id");
        assert!(modules_of(&ghost).await.is_err());
        assert!(current_modules().await.is_err());
        // In the tenant the central database is still the one that answers.
        add_hidden(TENANT_MARKER, "shop1");
        let inside = db::using_connection("tenant:shop1", current_modules()).await;
        assert_eq!(inside.expect("in a tenant"), modules);
    })
    .await;

    // The gate reads the modules itself.
    let shop = |path| app.get(path).header("shop", "shop1");
    shop("/sales").await.assert_ok().assert_see("open");
    shop("/pharmacy").await.assert_not_found();
    app.get("/sales").await.assert_not_found();
    // A tenant the central database does not know: an error page, not the module's page.
    let ghost = app.get("/sales").header("shop", "ghost").await;
    ghost.assert_status(500);

    // A store that is there and cannot read is an error, never "the module is on".
    app.scope(async || {
        let central = db::connection("central").expect("central");
        let dropped = central.query("DROP TABLE tenant_modules").statement().await;
        dropped.expect("the table is gone");
    })
    .await;
    shop("/sales").await.assert_status(500);
}
