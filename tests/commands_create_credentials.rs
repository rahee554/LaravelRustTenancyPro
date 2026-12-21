//! SEC-M6: `tenant:create --password-file` is optional. It is required only with `--username`.
//! Without both the create succeeds with no operator credential (the default or a generated
//! limited user applies); half a pair is refused before anything is written, and no error or
//! output ever carries the password.
#![cfg(feature = "laravel")]

mod admin_common;

use std::sync::Arc;

use admin_common::FakeAdmin;
use laravel::container::Registrar;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;

const BASE: &str = "tenant:create acme --domain=acme.example.com --database=tenant_acme";

fn app(admin: Arc<FakeAdmin>) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenantAdmin>(admin.clone());
        })
        .create()
}

#[laravel::test]
async fn create_without_a_username_or_password_file_succeeds() {
    let admin = Arc::new(FakeAdmin::default());
    app(admin.clone())
        .command(BASE)
        .await
        .assert_successful()
        .assert_output_contains("Created tenant: acme");
    assert_eq!(*admin.passwords.lock().unwrap(), vec![""]);
}

#[laravel::test]
async fn a_username_without_a_password_file_is_refused_before_any_write() {
    let admin = Arc::new(FakeAdmin::default());
    app(admin.clone())
        .command(&format!("{BASE} --username=ops_user"))
        .await
        .assert_failed()
        .assert_error_output_contains("--username needs --password-file")
        .assert_output_missing("Created tenant");
    assert_eq!(admin.writes(), 0);
}

#[laravel::test]
async fn a_password_file_without_a_username_is_refused_and_never_read() {
    let admin = Arc::new(FakeAdmin::default());
    let file = std::env::temp_dir().join(format!("af-m6-{}.pw", std::process::id()));
    std::fs::write(&file, "s3cret-pw\n").unwrap();
    let f = file.display().to_string().replace('\\', "/");
    app(admin.clone())
        .command(&format!("{BASE} --password-file={f}"))
        .await
        .assert_failed()
        .assert_error_output_contains("only used with --username")
        .assert_error_output_missing("s3cret-pw")
        .assert_output_missing("s3cret-pw");
    assert_eq!(admin.writes(), 0);
    let _ = std::fs::remove_file(&file);
}
