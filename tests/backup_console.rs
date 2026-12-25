//! BACKUP-001 console commands `tenant:backup` and `tenant:restore`.
#![cfg(feature = "laravel")]

mod backup_common;

use std::sync::Arc;

use backup_common::*;
use laravel::console::Signal;
use laravel::container::Registrar;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::backend::{BackendError, BoxFuture};
use laravel_rust_tenancy_pro::middleware::TenantEngine;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;
use laravel_rust_tenancy_pro::ops::backup::{
    BackupError, ProcessRunner, TenantConnections, ToolCommand, ToolIo, ToolOutput,
};
use laravel_rust_tenancy_pro::ops::delete::{DeletionSchedule, ScheduledDeletion};
use laravel_rust_tenancy_pro::{TenancyBackend, TenantFolders, TenantId};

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

/// Tenant `a` is due, whatever happens.
struct AlwaysDue;
impl DeletionSchedule for AlwaysDue {
    fn schedule<'a>(&'a self, _: &'a TenantId, _: u64) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Ok(()) })
    }
    fn due(&self, purge_after: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
        let id = TenantId::new("a").unwrap();
        Box::pin(async move { Ok(vec![ScheduledDeletion { id, purge_after }]) })
    }
}

fn app(runner: &Arc<FakeRunner>) -> laravel::Application {
    app_with(Arc::new(Shared(runner.clone())))
}

fn app_with(runner: Arc<dyn ProcessRunner>) -> laravel::Application {
    app_on(runner, true)
}

/// `engine`: the application registers its `TenantEngine`.
fn app_on(runner: Arc<dyn ProcessRunner>, engine: bool) -> laravel::Application {
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenancyBackend>(Arc::new(Backend(vec!["a"])));
            app.instance_as::<dyn TenantConnections>(Arc::new(connections()));
            app.instance_as::<dyn TenantAdmin>(Arc::new(suspended()));
            app.instance_as::<dyn DeletionSchedule>(Arc::new(AlwaysDue));
            app.instance_as::<dyn ProcessRunner>(runner.clone());
            // A purge saves the files too, so it must know where they are. Without a directory for
            // backups these folders would be the place, which is `backup_default_folder.rs`.
            if std::env::var_os("TENANCY_PRO_BACKUP_DIR").is_some() {
                app.instance(TenantFolders::new(
                    std::env::temp_dir().join("tp-no-tenants"),
                ));
            }
            if engine {
                app.instance(TenantEngine::MySql);
            }
        })
        .create()
}

// `set_var` is unsafe in edition 2024 and the crate forbids unsafe, so this process never changes
// its environment. The tests that need TENANCY_PRO_BACKUP_DIR set, or unset where the machine sets
// it, run again in a child process (`in_child`).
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
        "put_back",
    ] {
        assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
    }
}

#[laravel::test]
async fn backup_and_restore_refuse_without_a_backup_directory() {
    if std::env::var_os("TENANCY_PRO_BACKUP_DIR").is_some() {
        let name = "backup_and_restore_refuse_without_a_backup_directory";
        assert!(!in_child(name, &[]), "a child has the variable unset");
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

/// Review S3: an unknown engine is never taken for MySQL. A purge would drop the tenant after a
/// backup of something else.
#[laravel::test]
async fn without_a_registered_engine_nothing_is_backed_up_restored_or_dropped() {
    let runner = Arc::new(FakeRunner::new(DUMP_A));
    let app = app_on(Arc::new(Shared(runner.clone())), false);
    for command in [
        "tenant:backup a",
        "tenant:restore a a.sql --confirm=a",
        "tenant:purge-due --execute",
    ] {
        app.command(command)
            .await
            .assert_failed()
            .assert_error_output_contains("TenantEngine::MySql");
    }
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
            app.instance(TenantEngine::MySql);
        })
        .create();
    app.command("tenant:restore a a.sql --confirm=a")
        .await
        .assert_failed();
    assert!(runner.calls().is_empty(), "no tool ran");
}

/// True in a child process. Otherwise runs the test `name` of this binary again in one, with the
/// backup settings of `env` only, and checks that it ran and passed.
fn in_child(name: &str, env: &[(&str, &std::path::Path)]) -> bool {
    const CHILD: &str = "TENANCY_PRO_TEST_CHILD";
    if std::env::var_os(CHILD).is_some_and(|v| v == name) {
        return true;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", name]).env(CHILD, name);
    for unset in [
        "TENANCY_PRO_BACKUP_DIR",
        "TENANCY_PRO_BACKUP_ROUTINES",
        "TENANCY_PRO_MYSQL",
        "TENANCY_PRO_MYSQLDUMP",
    ] {
        child.env_remove(unset);
    }
    let out = child.envs(env.iter().copied()).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
    false
}

/// Only `--allow-routines` lets a restore run routines: not `TENANCY_PRO_BACKUP_ROUTINES`, which
/// decides what the pre-restore backup and `tenant:backup` write, and not `--force`.
#[laravel::test]
async fn only_the_flag_opts_a_restore_in_to_routines() {
    let backups = dir("console-routines");
    let env = [
        ("TENANCY_PRO_BACKUP_DIR", backups.as_path()),
        ("TENANCY_PRO_BACKUP_ROUTINES", "true".as_ref()),
    ];
    if !in_child("only_the_flag_opts_a_restore_in_to_routines", &env) {
        let _ = std::fs::remove_dir_all(&backups);
        return;
    }
    let backups = std::path::PathBuf::from(std::env::var_os("TENANCY_PRO_BACKUP_DIR").unwrap());
    let trigger = "DELIMITER ;;\nCREATE TRIGGER g BEFORE INSERT ON t FOR EACH ROW SET NEW.a = 1 ;;\nDELIMITER ;\n";
    let dump = DUMP_A.replace("INSERT INTO t VALUES (1);\n", trigger);
    std::fs::write(backups.join("r.sql"), &dump).unwrap();
    let runner = Arc::new(FakeRunner::new(DUMP_A));
    let app = app(&runner);
    for flags in ["", " --force"] {
        app.command(&format!("tenant:restore a r.sql --confirm=a{flags}"))
            .await
            .assert_failed();
    }
    assert!(runner.calls().is_empty(), "no tool ran");
    app.command("tenant:restore a r.sql --confirm=a --allow-routines")
        .await
        .assert_successful();
    assert_eq!(runner.programs(), ["mysqldump", "mysql"]);
    let backup = &runner.calls()[0].args;
    assert!(backup.iter().any(|a| a == "--routines"), "{backup:?}");
    assert_eq!(runner.stdin_seen.lock().unwrap().as_slice(), [dump]);
}

/// The setting reaches `tenant:backup` and the backup before a scheduled drop; an unknown value
/// stops both.
#[laravel::test]
async fn the_routines_setting_decides_what_a_backup_writes() {
    let name = "the_routines_setting_decides_what_a_backup_writes";
    let Some(value) = std::env::var_os("TENANCY_PRO_TEST_CHILD")
        .and_then(|_| std::env::var("TENANCY_PRO_BACKUP_ROUTINES").ok())
    else {
        for value in ["true", "false", "yes"] {
            let backups = dir(&format!("console-setting-{value}"));
            let env = [
                ("TENANCY_PRO_BACKUP_DIR", backups.as_path()),
                ("TENANCY_PRO_BACKUP_ROUTINES", value.as_ref()),
            ];
            assert!(!in_child(name, &env));
            let _ = std::fs::remove_dir_all(&backups);
        }
        return;
    };
    for command in ["tenant:purge-due --execute", "tenant:backup a"] {
        let runner = Arc::new(FakeRunner::new(DUMP_A));
        let app = app(&runner);
        // The name of a backup holds only the second it was made in.
        let backups = std::env::var_os("TENANCY_PRO_BACKUP_DIR").unwrap();
        for file in std::fs::read_dir(backups).unwrap() {
            std::fs::remove_file(file.unwrap().path()).unwrap();
        }
        let result = app.command(command).await;
        if value == "yes" {
            result.assert_failed();
            assert!(runner.calls().is_empty(), "no tool ran");
            continue;
        }
        let args = &runner.calls()[0].args;
        let has = |flag: &str| args.iter().any(|a| a == flag);
        assert_eq!(has("--routines"), value == "true", "{args:?}");
        assert_eq!(has("--skip-routines"), value == "false", "{args:?}");
        if command == "tenant:backup a" {
            result.assert_successful();
        }
    }
}

/// Ctrl-C ends each command with an error that says so, after its cleanup.
#[laravel::test]
async fn a_signal_stops_the_tool_and_leaves_no_partial_file() {
    let backups = dir("console-signal");
    let env = [("TENANCY_PRO_BACKUP_DIR", backups.as_path())];
    let child = in_child("a_signal_stops_the_tool_and_leaves_no_partial_file", &env);
    let _ = std::fs::remove_dir_all(&backups);
    if !child {
        return;
    }
    let backups = std::path::PathBuf::from(std::env::var_os("TENANCY_PRO_BACKUP_DIR").unwrap());

    let app = app_with(Arc::new(UntilStopped("mysqldump")));
    app.command("tenant:backup a")
        .sends_signal(Signal::Interrupt)
        .await
        .assert_failed()
        .assert_error_output_contains("cancelled");
    assert!(listing(&backups).is_empty(), "{:?}", listing(&backups));
    app.command("tenant:purge-due --execute")
        .sends_signal(Signal::Interrupt)
        .await
        .assert_failed()
        .assert_output_contains("a not dropped, hook failed: the run was cancelled");
    assert!(listing(&backups).is_empty(), "{:?}", listing(&backups));

    // The load is cancelled after the pre-restore backup, which stays and is named.
    std::fs::write(backups.join("a.sql"), DUMP_A).unwrap();
    let app = app_with(Arc::new(UntilStopped("mysql")));
    let result = app
        .command("tenant:restore a a.sql --confirm=a")
        .sends_signal(Signal::Interrupt)
        .await;
    let files = listing(&backups);
    assert_eq!(files.len(), 2, "{files:?}");
    let saved = files.iter().find(|name| *name != "a.sql").unwrap();
    result
        .assert_failed()
        .assert_error_output_contains("cancelled")
        .assert_error_output_contains("partly restored")
        .assert_error_output_contains(saved);
}
