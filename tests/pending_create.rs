//! `tenant:create` with a pool of pre-created databases, through the console and the port steps,
//! and the `tenant:pending-*` commands.
#![cfg(feature = "laravel")]

mod admin_common;
mod pending_common;

use std::sync::Arc;

use admin_common::FakeAdmin;
use laravel::container::Registrar;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;
use laravel_rust_tenancy_pro::pending::{PendingPool, PendingState};
use pending_common::Pool;

const CREATE: &str = "tenant:create acme --domain=acme.example.com";

fn app(admin: Arc<FakeAdmin>, pool: Option<Arc<Pool>>) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(laravel::config::Env::from_iter([("APP_ENV", "testing")]))
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenantAdmin>(admin.clone());
            if let Some(pool) = &pool {
                app.instance(PendingPool::new(pool.clone(), pool.clone()));
            }
        })
        .create()
}

/// A fake admin and pool that share the list of existing databases.
fn filled(state: PendingState, schema: &str) -> (Arc<FakeAdmin>, Arc<Pool>) {
    let admin = Arc::new(FakeAdmin::default());
    admin.databases.lock().unwrap().push("tenant_pool_a".into());
    let pool = Arc::new(Pool::default());
    pool.put("tenant_pool_a", state, schema);
    (admin, pool)
}

fn log(admin: &FakeAdmin) -> Vec<String> {
    admin.log.lock().unwrap().clone()
}

#[laravel::test]
async fn a_ready_database_is_adopted_and_not_created() {
    let (admin, pool) = filled(PendingState::Ready, "m1");
    app(admin.clone(), Some(pool.clone()))
        .command(CREATE)
        .await
        .assert_successful()
        .assert_output_contains("Created tenant: acme (status inactive)")
        .assert_output_contains("Database: tenant_pool_a (pre-created)");
    assert_eq!(
        log(&admin),
        [
            "reserve:acme",
            "adopt-db:tenant_pool_a",
            "migrate:tenant_pool_a",
            "finish:acme"
        ]
    );
    assert!(pool.rows().is_empty(), "a used database leaves the pool");
}

#[laravel::test]
async fn without_a_current_database_it_creates_the_normal_way() {
    for pool in [
        None,
        Some(filled(PendingState::Ready, "m0").1),
        Some(filled(PendingState::Building, "m1").1),
    ] {
        let admin = Arc::new(FakeAdmin::default());
        app(admin.clone(), pool)
            .command(CREATE)
            .await
            .assert_successful()
            .assert_output_contains("Database: tenant_acme");
        assert!(log(&admin).contains(&"create-db:tenant_acme".to_owned()));
    }
}

#[laravel::test]
async fn an_explicit_database_never_uses_the_pool() {
    let (admin, pool) = filled(PendingState::Ready, "m1");
    app(admin.clone(), Some(pool.clone()))
        .command(&format!("{CREATE} --database=tenant_mine"))
        .await
        .assert_successful();
    assert!(log(&admin).contains(&"create-db:tenant_mine".to_owned()));
    assert_eq!(pool.rows().len(), 1);
}

#[laravel::test]
async fn a_refused_create_gives_the_database_back() {
    let (admin, pool) = filled(PendingState::Ready, "m1");
    admin
        .central_domains
        .lock()
        .unwrap()
        .push("acme.example.com".into());
    app(admin.clone(), Some(pool.clone()))
        .command(CREATE)
        .await
        .assert_failed();
    assert_eq!(
        pool.rows(),
        [("tenant_pool_a".to_owned(), PendingState::Ready)]
    );
}

#[laravel::test]
async fn a_failed_migration_drops_the_claimed_database_and_its_record() {
    let (admin, pool) = filled(PendingState::Ready, "m1");
    admin.fail_at.lock().unwrap().push("migrate".into());
    app(admin.clone(), Some(pool.clone()))
        .command(CREATE)
        .await
        .assert_failed();
    assert!(pool.rows().is_empty());
    assert!(admin.databases.lock().unwrap().is_empty());
    assert!(admin.tenants.lock().unwrap().is_empty());
}

#[laravel::test]
async fn a_rerun_after_a_stop_between_claim_and_use_takes_the_same_database() {
    let (admin, pool) = filled(PendingState::Ready, "m1");
    pool.claim_for("tenant_pool_a", "acme");
    app(admin.clone(), Some(pool.clone()))
        .command(CREATE)
        .await
        .assert_successful()
        .assert_output_contains("Database: tenant_pool_a (pre-created)");
    assert!(pool.rows().is_empty());
}

#[laravel::test]
async fn the_commands_fill_list_and_clear_and_need_a_pool() {
    let admin = Arc::new(FakeAdmin::default());
    app(admin.clone(), None)
        .command("tenant:pending-create")
        .await
        .assert_failed();

    let pool = Arc::new(Pool::default());
    let app = app(admin, Some(pool.clone()));
    app.command("tenant:pending-create --count=2")
        .await
        .assert_successful()
        .assert_output_contains("Ready: 2");
    app.command("tenant:pending-list")
        .await
        .assert_successful()
        .assert_output_contains("current");
    app.command("tenant:pending-clear").await.assert_failed();
    assert_eq!(pool.rows().len(), 2, "nothing without --confirm=pending");
    app.command("tenant:pending-clear --confirm=pending")
        .await
        .assert_successful()
        .assert_output_contains("Removed 2 database(s).");
    assert!(pool.rows().is_empty());
}
