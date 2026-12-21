//! BACKUP-001 console commands `tenant:backup` and `tenant:restore`.
#![cfg(feature = "laravel")]

mod backup_common;

use std::sync::Arc;

use backup_common::*;
use laravel::container::Registrar;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::TenancyBackend;
use laravel_rust_tenancy_pro::backend::BoxFuture;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;
use laravel_rust_tenancy_pro::ops::backup::{
    BackupError, ProcessRunner, TenantConnections, ToolCommand, ToolIo, ToolOutput,
};

struct Shared(Arc<FakeRunner>);
impl ProcessRunner for Shared {
    fn run<'a>(
        &'a self,
        c: &'a ToolCommand,
        io: ToolIo,
    ) -> BoxFuture<'a, Result<ToolOutput, BackupError>> {
        self.0.run(c, io)
    }
}

fn app(runner: &Arc<FakeRunner>) -> laravel::Application {
    let shared = runner.clone();
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenancyBackend>(Arc::new(Backend(vec!["a"])));
            app.instance_as::<dyn TenantConnections>(Arc::new(connections()));
            app.instance_as::<dyn TenantAdmin>(Arc::new(suspended()));
            app.instance_as::<dyn ProcessRunner>(Arc::new(Shared(shared.clone())));
        })
        .create()
}

// `set_var` is unsafe in edition 2024 and the crate forbids unsafe, so the environment is
// never changed: these tests run the console paths with TENANCY_PRO_BACKUP_DIR unset (skipped
// if the machine sets it), which is the fail-closed refusal path.
#[laravel::test]
async fn commands_are_registered_and_parse_their_arguments() {
    let runner = Arc::new(FakeRunner::new(DUMP_A));
    let app = app(&runner);
    let definition = app.scope(async || laravel::console::commands()).await;
    let backup = definition.find_subcommand("tenant:backup").unwrap();
    assert!(backup.get_arguments().any(|a| a.get_id() == "id"));
    let restore = definition.find_subcommand("tenant:restore").unwrap();
    let args: Vec<_> = restore
        .get_arguments()
        .map(|a| a.get_id().as_str().to_owned())
        .collect();
    for want in [
        "id",
        "file",
        "confirm",
        "force",
        "allow_routines",
        "live",
        "no_backup",
    ] {
        assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
    }
}

#[laravel::test]
async fn backup_and_restore_refuse_without_a_backup_directory() {
    if std::env::var_os("TENANCY_PRO_BACKUP_DIR").is_some() {
        return;
    }
    let runner = Arc::new(FakeRunner::new(DUMP_A));
    let app = app(&runner);
    app.command("tenant:backup a").await.assert_failed();
    app.command("tenant:restore a a.sql").await.assert_failed();
    app.command("tenant:restore a a.sql --force")
        .await
        .assert_failed();
    app.command("tenant:restore a a.sql --allow-routines")
        .await
        .assert_failed();
    app.command("tenant:restore a a.sql --confirm=a --live --no-backup")
        .await
        .assert_failed();
    assert!(runner.calls().is_empty(), "no tool ran");
}

/// Without a registered `TenantAdmin` the restore command cannot resolve and fails closed.
#[laravel::test]
async fn restore_without_a_tenant_admin_fails_and_runs_nothing() {
    let runner = Arc::new(FakeRunner::new(DUMP_A));
    let shared = runner.clone();
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenancyBackend>(Arc::new(Backend(vec!["a"])));
            app.instance_as::<dyn TenantConnections>(Arc::new(connections()));
            app.instance_as::<dyn ProcessRunner>(Arc::new(Shared(shared.clone())));
        })
        .create();
    app.command("tenant:restore a a.sql --confirm=a")
        .await
        .assert_failed();
    assert!(runner.calls().is_empty(), "no tool ran");
}
