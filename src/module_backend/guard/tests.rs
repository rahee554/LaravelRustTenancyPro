use super::*;
use crate::fake_backend::FakeBackend;
use crate::laravel::ModuleMigrations;
use crate::module_store::TenancyModules;
use crate::modules::ModuleCatalog;
use crate::seeding::ModuleSeeders;

fn modules() -> TenancyModules {
    TenancyModules::new(
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new(),
        ModuleSeeders::new(),
    )
    .with_backend()
}

async fn problem_after(register: impl FnOnce(&mut Registrar) + Send + 'static) -> Option<String> {
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(register)
        .create();
    app.scope(async || problem().await).await
}

fn own_backend(app: &mut Registrar) {
    app.instance_as::<dyn TenancyBackend>(Arc::new(FakeBackend::default()));
}

#[laravel::test]
async fn the_order_of_registration_is_checked() {
    let alone = problem_after(|app| modules().register(app)).await;
    assert_eq!(alone, None);
    // Registered first, the application's own is replaced: nothing left to tell.
    let before = problem_after(|app| {
        own_backend(app);
        modules().register(app);
    })
    .await;
    assert_eq!(before, None);
    let after = problem_after(|app| {
        modules().register(app);
        own_backend(app);
    })
    .await;
    assert!(after.is_some_and(|p| p.contains("TenancyBackend")));
    let allowed = problem_after(|app| {
        modules().allow_replacement().register(app);
        own_backend(app);
    })
    .await;
    assert_eq!(allowed, None);
}

#[laravel::test]
async fn two_of_the_package_stacks_are_refused() {
    let both = problem_after(|app| {
        modules().register(app);
        modules().register(app);
    })
    .await;
    assert!(both.is_some_and(|p| p.starts_with("both ")));
}

#[laravel::test]
async fn only_a_create_may_migrate_an_unfinished_tenant() {
    assert!(!creating());
    during_create(async { assert!(creating()) }).await;
    assert!(!creating());
}

#[laravel::test]
async fn a_stack_that_takes_mysqls_place_without_fronting_it_is_reported() {
    let taken = problem_after(|app| {
        mysql_registered(app);
        modules().register(app);
    })
    .await;
    assert!(taken.is_some_and(|p| p.starts_with("MysqlTenancy")));
    assert_eq!(problem_after(mysql_registered).await, None);
}

/// Boots an application that has the package's provider, as a real one does.
async fn boot(register: impl FnOnce(&mut Registrar) + Send + 'static) -> laravel::Result<()> {
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_providers(|providers| {
            providers.add(crate::TenancyServiceProvider::new());
        })
        .with_services(register)
        .create()
        .boot()
        .await
}

#[laravel::test]
async fn a_replaced_backend_stops_the_boot() {
    boot(|app| modules().register(app))
        .await
        .expect("the package's own backend boots");
    let replaced = boot(|app| {
        modules().register(app);
        own_backend(app);
    })
    .await;
    let error = replaced.expect_err("a replaced backend").to_string();
    assert!(error.contains("TenancyBackend"), "{error}");
}

#[cfg(feature = "mysql")]
#[laravel::test]
async fn a_mysql_only_application_boots() {
    let mysql = crate::mysql::MysqlTenancy::new(
        crate::mysql::settings::test_settings(),
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new(),
        ModuleSeeders::new(),
    );
    boot(move |app| mysql.register(app)).await.expect("boots");
}
