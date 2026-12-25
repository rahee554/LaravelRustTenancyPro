//! `tenant:backup`, `tenant:restore` and the functions of `backups` for SQLite tenants, with nothing
//! but the container to say which engine and which folder.
#![cfg(all(feature = "laravel", feature = "sqlite"))]

mod backup_common;

use std::path::Path;
use std::sync::Arc;

use backup_common::*;
use laravel::container::Registrar;
use laravel::testing::MakesConsoleRequests;
use laravel_rust_tenancy_pro::middleware::TenantEngine;
use laravel_rust_tenancy_pro::ops::admin::TenantAdmin;
use laravel_rust_tenancy_pro::ops::backup::{StopFlag, TenantConnections};
use laravel_rust_tenancy_pro::ops::restore::RestoreRequest;
use laravel_rust_tenancy_pro::ops::tenant_backup::BackupEngine;
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::{TenancyBackend, TenantFolders, TenantId, backups};
use rusqlite::Connection;

fn app(base: &Path, other_engine: bool) -> laravel::Application {
    let base = base.to_path_buf();
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            laravel_rust_tenancy_pro::commands::register(app);
            app.instance_as::<dyn TenancyBackend>(Arc::new(Backend(vec!["a", "b"])));
            app.instance_as::<dyn TenantConnections>(Arc::new(connections()));
            app.instance_as::<dyn TenantAdmin>(Arc::new(suspended()));
            app.instance(TenantFolders::new(&base));
            app.instance(TenantEngine::sqlite(SqliteDirectory::new(&base).unwrap()));
            if other_engine {
                app.instance(BackupEngine::MySql);
            }
        })
        .create()
}

/// Tenant `a` with one note, and its folders.
fn tenant(name: &str) -> (std::path::PathBuf, TenantFolders, Connection) {
    let base = dir(name).canonicalize().unwrap();
    let folders = TenantFolders::new(&base);
    let id = TenantId::new("a").unwrap();
    let directory = SqliteDirectory::new(&base).unwrap();
    directory.create_folder(&id).unwrap();
    let live = Connection::open(folders.database(&id).join("tenant_a.sqlite")).unwrap();
    live.execute_batch("CREATE TABLE notes (v TEXT); INSERT INTO notes VALUES ('old')")
        .unwrap();
    (base, folders, live)
}

fn note(conn: &Connection) -> String {
    conn.query_row("SELECT v FROM notes", [], |row| row.get(0))
        .unwrap()
}

/// Whether this process can run the test `name`: it cannot change its environment (see
/// `backup_console.rs`), so where the machine sets the variable the test runs in a child without it.
fn here(name: &str) -> bool {
    const DIR: &str = "TENANCY_PRO_BACKUP_DIR";
    if std::env::var_os(DIR).is_none() {
        return true;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    let out = child.args(["--exact", name]).env_remove(DIR).output();
    let out = out.unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
    false
}

#[laravel::test]
async fn the_commands_use_the_tenants_folder_and_the_registered_engine() {
    if !here("the_commands_use_the_tenants_folder_and_the_registered_engine") {
        return;
    }
    let (base, folders, live) = tenant("folder-console");
    let app = app(&base, false);
    app.command("tenant:backup a").await.assert_successful();
    let backups = folders.backups(&TenantId::new("a").unwrap());
    let names = listing(&backups);
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].starts_with("a-") && names[0].ends_with(".sqlite"));
    live.execute_batch("UPDATE notes SET v = 'new'").unwrap();
    let restore = format!("tenant:restore a {} --no-backup", names[0]);
    app.command(&restore).await.assert_failed();
    assert_eq!(note(&live), "new", "not confirmed");
    app.command(&format!("{restore} --confirm=a"))
        .await
        .assert_successful();
    assert_eq!(note(&live), "old");
    drop(live);
    let _ = std::fs::remove_dir_all(base);
}

#[laravel::test]
async fn an_application_can_call_the_same_functions() {
    if !here("an_application_can_call_the_same_functions") {
        return;
    }
    let (base, _, live) = tenant("folder-functions");
    let (refused, note_after) = app(&base, false)
        .scope(async || {
            let report = backups::backup("a", StopFlag::default()).await.unwrap();
            let file = report.file.file_name().unwrap().to_str().unwrap();
            live.execute_batch("UPDATE notes SET v = 'new'").unwrap();
            let request = RestoreRequest::new("a", file).backup(None);
            let refused = backups::restore(&request, false, StopFlag::default()).await;
            let request = request.confirmed("a");
            backups::restore(&request, false, StopFlag::default())
                .await
                .unwrap();
            (refused.is_err(), note(&live))
        })
        .await;
    assert!(refused, "not confirmed");
    assert_eq!(note_after, "old");
    drop(live);
    let _ = std::fs::remove_dir_all(base);
}

#[laravel::test]
async fn two_registered_engines_that_differ_stop_everything() {
    if !here("two_registered_engines_that_differ_stop_everything") {
        return;
    }
    let (base, folders, live) = tenant("folder-engines");
    app(&base, true)
        .command("tenant:backup a")
        .await
        .assert_failed()
        .assert_error_output_contains("not known to be the same");
    assert!(!folders.backups(&TenantId::new("a").unwrap()).exists());
    drop(live);
    let _ = std::fs::remove_dir_all(base);
}

/// The command with each scope, and what it says about the part that is not in the backup.
#[laravel::test]
async fn the_command_backs_up_and_restores_database_and_files() {
    if !here("the_command_backs_up_and_restores_database_and_files") {
        return;
    }
    let (base, folders, live) = tenant("folder-scopes");
    let id = TenantId::new("a").unwrap();
    let file = folders.files(&id).join("logo.txt");
    std::fs::create_dir_all(folders.files(&id)).unwrap();
    std::fs::write(&file, "old").unwrap();
    let app = app(&base, false);
    app.command("tenant:backup a")
        .await
        .assert_successful()
        .assert_output_contains("files are not in this backup");
    // Two backups of one second would have one name.
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    app.command("tenant:backup a --scope=both")
        .await
        .assert_successful()
        .assert_output_contains("files on S3 or another remote disk are in no backup");
    let names = listing(&folders.backups(&id));
    let set = names.iter().find(|name| name.ends_with(".both")).unwrap();
    live.execute_batch("UPDATE notes SET v = 'new'").unwrap();
    std::fs::write(&file, "new").unwrap();
    app.command(&format!("tenant:restore a {set} --no-backup --confirm=a"))
        .await
        .assert_successful();
    assert_eq!(note(&live), "old");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
    app.command("tenant:backup a --scope=all")
        .await
        .assert_failed();
    drop(live);
    let _ = std::fs::remove_dir_all(base);
}
