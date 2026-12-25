//! CMD-001 console: the five tenant admin commands through the real command list.
#![cfg(feature = "laravel")]

mod admin_common;

use std::sync::Arc;

use admin_common::*;
use laravel::container::Registrar;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::backend::{BackendResult, BoxFuture, TenancyBackend};
use laravel_rust_tenancy_pro::domain::Domain;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;
use laravel_rust_tenancy_pro::plan::Target;
use laravel_rust_tenancy_pro::tenant::TenantStatus;

/// Read only backend: tenant `a` has one pending migration. Any write panics.
struct Backend;

impl TenancyBackend for Backend {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec!["a".to_owned()]) })
    }
    fn expected_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec!["m1".to_owned(), "m2".to_owned()]) })
    }
    fn recorded_migrations<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(vec!["m1".to_owned()]) })
    }
    fn pending_seeders<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn apply_migrations<'a>(
        &'a self,
        _: &'a Target,
        _: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>> {
        panic!("tenant:migrate-status must not write");
    }
}

fn fake() -> Arc<FakeAdmin> {
    Arc::new(
        FakeAdmin::default()
            .with(summary("a", TenantStatus::Active, "a.x.com", "tenant_a"))
            .with(summary(
                "old",
                TenantStatus::Suspended,
                "o.x.com",
                "tenant_old",
            )),
    )
}

fn app(admin: Option<Arc<FakeAdmin>>) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenancyBackend>(Arc::new(Backend));
            if let Some(admin) = admin.clone() {
                app.instance_as::<dyn TenantAdmin>(admin);
            }
        })
        .create()
}

#[laravel::test]
async fn commands_are_registered() {
    let app = app(None);
    let def = app.scope(async || laravel::console::commands()).await;
    for name in [
        "tenant:create",
        "tenant:list",
        "tenant:show",
        "tenant:drop",
        "tenant:migrate-status",
        "tenant:backup",
        "tenant:migrate",
    ] {
        assert!(def.find_subcommand(name).is_some(), "{name}");
    }
}

#[laravel::test]
async fn list_and_show_print_no_credentials_and_unknown_fails() {
    let app = app(Some(fake()));
    app.command("tenant:list")
        .await
        .assert_successful()
        .assert_output_contains("old\tsuspended\to.x.com");
    app.command("tenant:show old")
        .await
        .assert_successful()
        .assert_output_contains("Database name: tenant_old")
        .assert_output_contains("Database host: db.internal");
    app.command("tenant:show ghost").await.assert_failed();
}

#[laravel::test]
async fn missing_port_fails_closed() {
    let app = app(None);
    app.command("tenant:list").await.assert_failed();
    app.command("tenant:drop old --confirm=old")
        .await
        .assert_failed();
}

/// A drop without `--now` drops nothing and prints the command that schedules it.
#[laravel::test]
async fn drop_without_now_names_the_scheduled_deletion() {
    let admin = fake();
    let app = app(Some(admin.clone()));
    app.command("tenant:drop old --confirm=old")
        .await
        .assert_failed()
        .assert_error_output_contains("tenant:schedule-drop old --confirm=old")
        .assert_error_output_contains("--now");
    assert!(admin.has_record("old"));
    assert_eq!(admin.writes(), 0);
}

/// `--no-backup` means nothing without `--now`, a hostile id is not printed back as a command, and
/// `--now` alone drops nothing when no backup can be made.
#[laravel::test]
async fn drop_now_needs_a_backup_or_the_word_that_there_is_none() {
    let admin = fake();
    let app = app(Some(admin.clone()));
    for command in [
        "tenant:drop old --confirm=old --no-backup",
        "tenant:drop old --confirm=old --now",
    ] {
        app.command(command).await.assert_failed();
    }
    app.command("tenant:drop \"old;rm\" --confirm=old")
        .await
        .assert_failed()
        .assert_error_output_missing("tenant:schedule-drop");
    assert!(admin.has_record("old"));
    assert_eq!(admin.writes(), 0);
    assert!(admin.dropped.lock().unwrap().is_empty());
}

#[laravel::test]
async fn drop_succeeds_only_with_confirm_and_refuses_otherwise() {
    let admin = fake();
    let app = app(Some(admin.clone()));
    app.command("tenant:drop old --now --no-backup")
        .await
        .assert_failed();
    app.command("tenant:drop old --yes --now")
        .await
        .assert_failed();
    app.command("tenant:drop old --confirm=nope --now --no-backup")
        .await
        .assert_failed();
    app.command("tenant:drop a --confirm=a --now --no-backup")
        .await
        .assert_failed()
        .assert_error_output_contains("tenant `a` is active")
        .assert_error_output_missing("Next:");
    assert!(admin.has_record("a"));
    assert!(admin.steps.lock().unwrap().is_empty());
    app.command("tenant:drop ghost --confirm=ghost --now --no-backup")
        .await
        .assert_failed();
    assert_eq!(admin.writes(), 0);
    app.command("tenant:drop old --confirm=old --now --no-backup")
        .await
        .assert_successful()
        .assert_output_contains("Dropped tenant: old");
    assert_eq!(
        *admin.dropped.lock().unwrap(),
        vec![("old".to_owned(), "tenant_old".to_owned())]
    );
}

#[laravel::test]
async fn migrate_status_is_read_only_and_refuses_unknown_tenant() {
    let app = app(None);
    app.command("tenant:migrate-status a")
        .await
        .assert_successful()
        .assert_output_contains("[tenant a] pending migrations: m2");
    app.command("tenant:migrate-status")
        .await
        .assert_successful()
        .assert_output_contains("[tenant a]");
    app.command("tenant:migrate-status ghost")
        .await
        .assert_failed();
}

#[laravel::test]
async fn create_needs_a_password_file_with_a_username_and_never_prints_the_password() {
    let admin = fake();
    let app = app(Some(admin.clone()));
    let file = std::env::temp_dir().join(format!("af-cmd001-{}.pw", std::process::id()));
    std::fs::write(&file, "s3cret-pw\n").unwrap();
    let f = file.display().to_string().replace('\\', "/");
    let base = "tenant:create acme --domain=ACME.example.com --database=tenant_acme";
    app.command(&format!("{base} --username=ops_user"))
        .await
        .assert_failed();
    app.command(&format!(
        "{base} --username=ops_user --password-file={f}.missing"
    ))
    .await
    .assert_failed();
    app.command(&format!(
        "tenant:create a --domain=z.example.com --database=tenant_z --username=ops_user --password-file={f}"
    ))
    .await
    .assert_failed();
    app.command(&format!(
        "tenant:create b --domain=z.example.com --database={CENTRAL} --username=ops_user --password-file={f}"
    ))
    .await
    .assert_failed();
    assert_eq!(admin.writes(), 0);
    let out = app
        .command(&format!("{base} --username=ops_user --password-file={f}"))
        .await;
    out.assert_successful()
        .assert_output_contains("Created tenant: acme")
        .assert_output_missing("s3cret-pw");
    assert_eq!(*admin.passwords.lock().unwrap(), vec!["s3cret-pw"]);
    let _ = std::fs::remove_file(&file);
}

#[laravel::test]
async fn create_failing_at_a_step_rolls_back_exits_nonzero_and_retries_cleanly() {
    let admin = Arc::new(FakeAdmin::default().failing_at("migrate"));
    let app = app(Some(admin.clone()));
    let file = std::env::temp_dir().join(format!("af-cmd001-fail-{}.pw", std::process::id()));
    std::fs::write(&file, "s3cret-pw\n").unwrap();
    let f = file.display().to_string().replace('\\', "/");
    let cmd = format!(
        "tenant:create acme --domain=acme.example.com --database=tenant_acme --username=ops_user --password-file={f}"
    );
    app.command(&cmd)
        .await
        .assert_failed()
        .assert_error_output_contains("failed at step `migrate`")
        .assert_error_output_contains("rolled back, nothing left")
        .assert_error_output_missing("s3cret-pw")
        .assert_output_missing("s3cret-pw")
        .assert_output_missing("Created tenant");
    assert!(!admin.has_record("acme"));
    assert!(admin.databases.lock().unwrap().is_empty());
    // The retry starts from nothing and succeeds.
    app.command(&cmd)
        .await
        .assert_successful()
        .assert_output_contains("Created tenant: acme")
        .assert_output_missing("s3cret-pw");
    assert!(admin.has_record("acme"));
    assert!(admin.provisioning_ids.lock().unwrap().is_empty());
    let _ = std::fs::remove_file(&file);
}

#[laravel::test]
async fn incomplete_rollback_is_reported_and_the_same_command_resumes_it() {
    let admin = Arc::new(
        FakeAdmin::default()
            .failing_at("migrate")
            .failing_at("drop_database"),
    );
    let app = app(Some(admin.clone()));
    let file = std::env::temp_dir().join(format!("af-cmd001-left-{}.pw", std::process::id()));
    std::fs::write(&file, "s3cret-pw\n").unwrap();
    let f = file.display().to_string().replace('\\', "/");
    let cmd = format!(
        "tenant:create acme --domain=acme.example.com --database=tenant_acme --username=ops_user --password-file={f}"
    );
    app.command(&cmd)
        .await
        .assert_failed()
        .assert_error_output_contains("rollback incomplete")
        .assert_error_output_contains("database tenant_acme")
        .assert_error_output_contains("tenant:drop acme --confirm=acme")
        .assert_error_output_missing("s3cret-pw");
    // The provisioning row is kept; the same command resumes it instead of calling it a duplicate.
    app.command("tenant:show acme")
        .await
        .assert_successful()
        .assert_output_contains("Status: inactive");
    app.command(&cmd)
        .await
        .assert_successful()
        .assert_output_contains("Created tenant: acme");
    assert!(admin.provisioning_ids.lock().unwrap().is_empty());
    // A finished tenant is a real duplicate now.
    app.command(&cmd)
        .await
        .assert_failed()
        .assert_error_output_contains("tenant `acme` already exists");
    // And tenant:drop still removes it: database first, then record.
    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful()
        .assert_output_contains("Dropped tenant: acme");
    assert!(!admin.has_record("acme"));
    let _ = std::fs::remove_file(&file);
}

#[laravel::test]
async fn drop_failing_after_side_effect_exits_nonzero_and_retry_reaches_the_port_again() {
    let admin = Arc::new(
        FakeAdmin::default()
            .with(summary(
                "old",
                TenantStatus::Suspended,
                "o.x.com",
                "tenant_old",
            ))
            .failing_drop_between_steps(),
    );
    let app = app(Some(admin.clone()));
    app.command("tenant:drop old --confirm=old --now --no-backup")
        .await
        .assert_failed()
        .assert_error_output_contains("record removal failed after dropping the database")
        .assert_error_output_contains("Next: run `tenant:drop old --confirm=old --now --no-backup`")
        .assert_output_missing("Dropped tenant");
    assert_eq!(admin.dropped.lock().unwrap().len(), 1);
    // Database gone, record still present: the state a retry can finish.
    assert!(admin.has_record("old"));
    assert!(admin.databases.lock().unwrap().is_empty());
    assert_eq!(*admin.steps.lock().unwrap(), vec!["drop-db:tenant_old"]);
    app.command("tenant:drop old --confirm=old --now --no-backup")
        .await
        .assert_successful()
        .assert_output_contains("Dropped tenant: old");
    assert!(!admin.has_record("old"));
    assert_eq!(
        *admin.steps.lock().unwrap(),
        vec![
            "drop-db:tenant_old",
            "drop-db-already-gone:tenant_old",
            "drop-record:old"
        ]
    );
    assert_eq!(
        *admin.dropped.lock().unwrap(),
        vec![
            ("old".to_owned(), "tenant_old".to_owned()),
            ("old".to_owned(), "tenant_old".to_owned())
        ]
    );
}

#[laravel::test]
async fn duplicate_domain_is_refused_case_insensitively_against_stored_domains() {
    let admin = Arc::new(FakeAdmin::default().with(summary(
        "a",
        TenantStatus::Active,
        "Shop.Example.COM",
        "tenant_a",
    )));
    let app = app(Some(admin.clone()));
    let file = std::env::temp_dir().join(format!("af-cmd001-dom-{}.pw", std::process::id()));
    std::fs::write(&file, "pw-dom\n").unwrap();
    let f = file.display().to_string().replace('\\', "/");
    app.command(&format!(
        "tenant:create b --domain=shop.example.com --database=tenant_b --username=ops_user --password-file={f}"
    ))
    .await
    .assert_failed()
    .assert_error_output_contains("already belongs to a tenant");
    assert_eq!(admin.writes(), 0);
    let _ = std::fs::remove_file(&file);
}
