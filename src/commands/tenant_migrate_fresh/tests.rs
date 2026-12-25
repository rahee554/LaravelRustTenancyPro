//! The command through the console with real SQLite files: the framework's drop, the identity
//! check, the backup and the seeders.

use std::path::PathBuf;
use std::sync::Arc;

use laravel::Application;
use laravel::config::app::Environment;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::testing::MakesConsoleRequests;

use super::*;
use crate::commands::TenantModuleStore;
use crate::middleware::TenantEngine;
use crate::modules::{CORE, ModuleCatalog};
use crate::seeding::{ModuleSeeders, SeedLedger};
use crate::sqlite::SqliteDirectory;
use crate::tenant_folder::TenantFolders;

mod fakes;

use fakes::{Files, Ledger, Modules, seeder};

fn app(files: &Files, environment: Environment, central: PathBuf) -> Application {
    let files = files.clone();
    Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_config(move |config, _| {
            let options = SqliteOptions::new()
                .filename(central.clone())
                .create_if_missing(true);
            config
                .database
                .connections
                .insert("central".into(), ConnectionConfig::sqlite(options));
            config.database.default = "central".into();
            config.app.env = environment.clone();
        })
        .with_services(move |app: &mut Registrar| {
            crate::commands::register(app);
            let files = Arc::new(files.clone());
            app.instance_as::<dyn TenancyBackend>(files.clone());
            app.instance_as::<dyn TenantConnections>(files.clone());
            app.instance_as::<dyn TenantAdmin>(files.clone());
            app.instance(TenantEngine::sqlite(
                SqliteDirectory::flat(&files.0).expect("scratch dir"),
            ));
            app.instance(TenantFolders::new(files.0.join("tenants")));
            app.instance_as::<dyn SeedLedger>(Arc::new(Ledger::default()));
            app.instance_as::<dyn TenantModuleStore>(Arc::new(Modules(
                ModuleCatalog::new([]).expect("core only"),
            )));
            app.instance(ModuleSeeders::new().register(CORE, seeder()));
        })
        .create()
}

const RUN: &str = "tenant:migrate-fresh a --confirm=a --force";

#[laravel::test]
async fn only_the_named_tenant_is_rebuilt_backed_up_and_seeded() {
    let files = Files::new();
    let (other, before) = (files.tables("b"), files.tables("a"));
    let app = app(&files, Environment::Local, files.0.join("central.sqlite"));
    app.command(&format!("{RUN} --seed"))
        .await
        .assert_successful()
        .assert_output_contains("1 migration(s) ran")
        .assert_output_contains("Backup taken before the drop")
        .assert_output_contains("Seeded: core");
    assert_ne!(files.tables("a"), before);
    assert_eq!(files.tables("a"), "migrations,notes");
    assert_eq!(
        files.text("a", "SELECT group_concat(owner) FROM notes"),
        "seeded"
    );
    assert_eq!(files.tables("b"), other);
    assert_eq!(files.text("b", "SELECT owner FROM notes"), "old");
    let backups = files.0.join("tenants").join("a").join("backups");
    assert!(std::fs::read_dir(backups).unwrap().count() > 0);
}

#[laravel::test]
async fn outside_local_it_needs_production_and_all_is_refused() {
    let files = Files::new();
    let before = files.tables("a");
    let app = app(
        &files,
        Environment::Production,
        files.0.join("central.sqlite"),
    );
    app.command(RUN)
        .await
        .assert_failed()
        .assert_error_output_contains("--production");
    app.command("tenant:migrate-fresh --all --confirm=all --force --production")
        .await
        .assert_failed()
        .assert_error_output_contains("--all is refused");
    assert_eq!(files.tables("a"), before);
    app.command(&format!("{RUN} --production --no-backup"))
        .await
        .assert_successful()
        .assert_output_contains("no backup was taken");
    assert_eq!(files.tables("a"), "migrations,notes");
}

#[laravel::test]
async fn a_tenant_file_that_is_the_central_database_is_refused() {
    let files = Files::new();
    let before = files.tables("a");
    // The central connection opens tenant a's file, under another name.
    let app = app(&files, Environment::Local, files.path("a"));
    app.command(&format!("{RUN} --no-backup"))
        .await
        .assert_failed()
        .assert_error_output_contains("central database");
    assert_eq!(files.tables("a"), before);
}

/// The application serves SQLite tenants only.
#[laravel::test]
async fn a_tenant_on_another_engine_or_without_a_working_backend_loses_nothing() {
    for stored in ["mysql", "mariadb", "pgsql"] {
        let files = Files::new();
        let before = files.tables("a");
        std::fs::write(files.0.join("a.engine"), stored).unwrap();
        let app = app(&files, Environment::Local, files.0.join("central.sqlite"));
        app.command(RUN)
            .await
            .assert_failed()
            .assert_error_output_contains(&format!("`{stored}`"));
        assert_eq!(files.tables("a"), before, "{stored}");
    }
    let files = Files::new();
    let before = files.tables("a");
    std::fs::write(files.0.join("a.engine"), "sqlite").unwrap();
    let app = app(&files, Environment::Local, files.0.join("central.sqlite"));
    std::fs::write(files.0.join("no-backend"), "").unwrap();
    app.command(RUN)
        .await
        .assert_failed()
        .assert_error_output_contains("cannot migrate this tenant");
    assert_eq!(files.tables("a"), before);
    std::fs::remove_file(files.0.join("no-backend")).unwrap();
    app.command(RUN).await.assert_successful();
}
