//! `tenant:module:enable` and `tenant:module:disable` through the framework's console, over an
//! in-memory store.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::modules::ModuleSpec;

/// One tenant, `acme`. `inventory` requires `stock`.
struct Store {
    catalog: ModuleCatalog,
    rows: Mutex<BTreeSet<String>>,
}

impl Store {
    fn rows(&self) -> Vec<String> {
        self.rows.lock().unwrap().iter().cloned().collect()
    }
}

impl TenantModuleStore for Store {
    fn catalog(&self) -> &ModuleCatalog {
        &self.catalog
    }

    fn stored<'a>(
        &'a self,
        tenant: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<Option<Vec<String>>>> {
        Box::pin(async move { Ok((tenant.as_str() == "acme").then(|| self.rows())) })
    }

    fn insert<'a>(
        &'a self,
        _tenant: &'a TenantId,
        modules: &'a [String],
        _enabled_by: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.rows.lock().unwrap().extend(modules.iter().cloned());
            Ok(())
        })
    }

    fn remove<'a>(
        &'a self,
        _tenant: &'a TenantId,
        module: &'a str,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move {
            self.rows.lock().unwrap().remove(module);
            Ok(())
        })
    }
}

fn app() -> (laravel::Application, Arc<Store>) {
    let catalog = ModuleCatalog::new([
        ModuleSpec::new("stock").unwrap(),
        ModuleSpec::new("inventory")
            .unwrap()
            .requires("stock")
            .unwrap(),
    ])
    .unwrap();
    let store = Arc::new(Store {
        catalog,
        rows: Mutex::new(BTreeSet::new()),
    });
    let registered = store.clone();
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            register(app);
            app.instance_as::<dyn TenantModuleStore>(registered.clone());
        })
        .create();
    (app, store)
}

#[laravel::test]
async fn enable_stores_the_module_and_what_it_requires() {
    let (app, store) = app();
    app.command("tenant:module:enable acme inventory")
        .await
        .assert_successful();
    assert_eq!(store.rows(), ["inventory", "stock"]);
    app.command("tenant:module:enable acme inventory")
        .await
        .assert_successful();
    assert_eq!(store.rows(), ["inventory", "stock"]);
}

#[laravel::test]
async fn disable_refuses_a_required_module_and_core() {
    let (app, store) = app();
    app.command("tenant:module:enable acme inventory")
        .await
        .assert_successful();
    app.command("tenant:module:disable acme stock")
        .await
        .assert_failed();
    app.command("tenant:module:disable acme core")
        .await
        .assert_failed();
    assert_eq!(store.rows(), ["inventory", "stock"]);
    app.command("tenant:module:disable acme inventory")
        .await
        .assert_successful();
    assert_eq!(store.rows(), ["stock"]);
}

#[laravel::test]
async fn unknown_tenants_and_modules_write_nothing() {
    let (app, store) = app();
    for command in [
        "tenant:module:enable ghost stock",
        "tenant:module:enable acme nope",
        "tenant:module:enable Bad.Id stock",
        "tenant:module:disable acme nope",
    ] {
        app.command(command).await.assert_failed();
    }
    assert!(store.rows().is_empty());
}
