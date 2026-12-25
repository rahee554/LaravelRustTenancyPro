//! CMD-001, ADR-0008 rollback through the console. A create that fails after the database step
//! (database made, row still provisioning) drops the database it made. Whatever the rollback
//! cannot remove stays a row that `tenant:list` and `tenant:show` report and that
//! `tenant:drop <id> --confirm=<id>` removes, database first, then record.
#![cfg(feature = "laravel")]

mod admin_common;

use std::sync::Arc;

use admin_common::FakeAdmin;
use laravel::container::Registrar;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;

/// No `--username`, so no password file: the default user.
const CREATE: &str = "tenant:create acme --domain=acme.example.com --database=tenant_acme";

fn app(admin: Arc<FakeAdmin>) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenantAdmin>(admin.clone());
        })
        .create()
}

fn is_provisioning(admin: &FakeAdmin, id: &str) -> bool {
    let ids = admin.provisioning_ids.lock().unwrap();
    ids.iter().any(|p| p == id)
}

/// Fails at `finish` (after CREATE DATABASE and migrate, before the marker is cleared), and the
/// row release fails too. The database this create made is dropped; the provisioning row stays,
/// is listed and shown, refused by `tenant:drop` without `--confirm`, and removed with it.
#[laravel::test]
async fn failure_after_the_database_step_drops_it_and_tenant_drop_removes_the_kept_row() {
    let admin = Arc::new(
        FakeAdmin::default()
            .failing_at("finish")
            .failing_at("release"),
    );
    let app = app(admin.clone());
    app.command(CREATE)
        .await
        .assert_failed()
        .assert_error_output_contains("failed at step `finish`")
        .assert_error_output_contains("rollback incomplete")
        .assert_error_output_contains("row for tenant acme (provisioning)")
        .assert_error_output_missing("database tenant_acme")
        .assert_error_output_contains("tenant:drop acme --confirm=acme")
        .assert_output_missing("Created tenant");
    assert_eq!(
        *admin.log.lock().unwrap(),
        vec![
            "reserve:acme",
            "create-db:tenant_acme",
            "migrate:tenant_acme",
            "rollback-drop-db:tenant_acme"
        ]
    );
    assert!(
        admin.databases.lock().unwrap().is_empty(),
        "the database it made is dropped"
    );
    assert!(admin.has_record("acme") && is_provisioning(&admin, "acme"));

    app.command("tenant:list")
        .await
        .assert_successful()
        .assert_output_contains("acme\tinactive\tacme.example.com");
    app.command("tenant:show acme")
        .await
        .assert_successful()
        .assert_output_contains("Status: inactive")
        .assert_output_contains("Database name: tenant_acme");

    // Refusal: no confirmation, nothing touched.
    app.command("tenant:drop acme --now --no-backup")
        .await
        .assert_failed();
    assert!(admin.has_record("acme"));
    assert!(admin.steps.lock().unwrap().is_empty());

    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful()
        .assert_output_contains("Dropped tenant: acme");
    assert_eq!(
        *admin.steps.lock().unwrap(),
        vec!["drop-db-already-gone:tenant_acme", "drop-record:acme"]
    );
    assert!(!admin.has_record("acme") && !is_provisioning(&admin, "acme"));
    // Nothing left: the same create now starts from scratch and succeeds.
    app.command(CREATE)
        .await
        .assert_successful()
        .assert_output_contains("Created tenant: acme (status inactive)");
    assert!(!is_provisioning(&admin, "acme"));
}

/// Fails at `migrate`, and dropping the database fails too. The row is kept because its database
/// is still there; abandoning the create with `tenant:drop` removes both, database first.
#[laravel::test]
async fn an_abandoned_create_whose_database_drop_failed_is_removed_by_tenant_drop() {
    let admin = Arc::new(
        FakeAdmin::default()
            .failing_at("migrate")
            .failing_at("drop_database"),
    );
    let app = app(admin.clone());
    app.command(CREATE)
        .await
        .assert_failed()
        .assert_error_output_contains("failed at step `migrate`")
        .assert_error_output_contains("rollback incomplete")
        .assert_error_output_contains("database tenant_acme")
        .assert_error_output_contains("row for tenant acme (provisioning)");
    assert_eq!(*admin.databases.lock().unwrap(), vec!["tenant_acme"]);
    assert!(admin.has_record("acme") && is_provisioning(&admin, "acme"));
    app.command("tenant:list")
        .await
        .assert_successful()
        .assert_output_contains("acme\tinactive\tacme.example.com");

    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful()
        .assert_output_contains("Dropped tenant: acme");
    assert_eq!(
        *admin.steps.lock().unwrap(),
        vec!["drop-db:tenant_acme", "drop-record:acme"]
    );
    assert!(admin.databases.lock().unwrap().is_empty());
    assert!(!admin.has_record("acme") && !is_provisioning(&admin, "acme"));
    assert!(admin.owned.lock().unwrap().is_empty());
}
