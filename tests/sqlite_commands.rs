//! Every tenant command in an application whose tenants are SQLite files only, wired as
//! `docs/GUIDE.md` says: `TenancyModules::with_backend`, a registered engine, and nothing else.
//! Real files, no server.
//!
//! `cargo test --features sqlite,laravel --test sqlite_commands`

#![cfg(all(feature = "sqlite", feature = "laravel"))]

#[path = "sqlite_commands/app.rs"]
mod app;
#[path = "sqlite_commands/modules.rs"]
mod modules;

use app::Shop;
use laravel::testing::MakesConsoleRequests;

/// No command may fail because the application has nothing registered for it.
#[laravel::test]
async fn no_tenant_command_misses_a_registration() {
    let shop = Shop::new("ports");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    let mut missing = Vec::new();
    for command in [
        "tenant:list",
        "tenant:show ghost",
        "tenant:create acme --domain=acme.test",
        "tenant:activate acme",
        "tenant:suspend acme",
        "tenant:domain:list acme",
        "tenant:maintenance status",
        "tenant:schedule-drop acme --confirm=acme",
        "tenant:purge-due",
        "tenant:restore acme none.sqlite --confirm=acme",
        "tenant:drop acme --confirm=acme",
        "tenant:drop acme --confirm=acme --now",
    ] {
        if app
            .command(command)
            .await
            .error_output()
            .contains("there's no `")
        {
            missing.push(command);
        }
    }
    assert!(missing.is_empty(), "nothing is registered for {missing:#?}");
}

/// The life of a tenant, from its creation to its deletion, with the commands alone.
#[laravel::test]
async fn a_tenant_lives_and_ends_through_the_commands() {
    let shop = Shop::new("life");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful()
        .assert_output_contains("Created tenant: acme");
    assert!(shop.file("acme").is_file());
    app.command("tenant:list")
        .await
        .assert_successful()
        .assert_output_contains("acme\tinactive\tacme.test");
    app.command("tenant:show acme")
        .await
        .assert_successful()
        .assert_output_contains("Database name: tenant_acme");
    app.command("tenant:activate acme")
        .await
        .assert_successful();
    for command in [
        "tenant:domain:attach acme shop.acme.test",
        "tenant:domain:primary acme shop.acme.test",
        "tenant:domain:detach acme acme.test",
        "tenant:maintenance on acme --confirm=acme --message=Soon",
        "tenant:maintenance off acme",
        "tenant:backup acme",
    ] {
        app.command(command).await.assert_successful();
    }
    app.command("tenant:domain:list acme")
        .await
        .assert_successful()
        .assert_output_contains("shop.acme.test")
        .assert_output_missing(" acme.test");

    // An active tenant is neither scheduled nor dropped.
    app.command("tenant:schedule-drop acme --confirm=acme")
        .await
        .assert_failed()
        .assert_error_output_contains("is active");
    app.command("tenant:suspend acme").await.assert_successful();
    let backup = shop.backups("acme").pop().expect("a backup");
    app.command(&format!("tenant:restore acme {backup} --confirm=acme"))
        .await
        .assert_successful();
    app.command("tenant:schedule-drop acme --confirm=acme --days=1")
        .await
        .assert_successful();
    app.command("tenant:purge-due --execute")
        .await
        .assert_successful()
        .assert_output_contains("Nothing is due.");
    assert!(shop.file("acme").is_file());

    // The day is over.
    shop.central("UPDATE tenant_deletions SET purge_after = 1");
    let before = shop.backups("acme").len();
    app.command("tenant:purge-due")
        .await
        .assert_successful()
        .assert_output_contains("Dry run");
    assert!(shop.file("acme").is_file());
    app.command("tenant:purge-due --execute")
        .await
        .assert_successful()
        .assert_output_contains("acme");
    assert!(!shop.file("acme").exists());
    assert_eq!(shop.backups("acme").len(), before + 1, "a backup first");
    app.command("tenant:show acme").await.assert_failed();
}

/// `tenant:drop` alone deletes nothing; with `--now` it makes a backup first.
#[laravel::test]
async fn a_drop_waits_or_backs_up() {
    let shop = Shop::new("drop");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful();
    app.command("tenant:drop acme --confirm=acme")
        .await
        .assert_failed()
        .assert_error_output_contains("tenant:schedule-drop acme --confirm=acme");
    assert!(shop.file("acme").is_file());

    // The backup is not possible, so nothing is dropped.
    let backups = shop.folder("acme").join("backups");
    std::fs::write(&backups, "in the way").expect("a file");
    app.command("tenant:drop acme --confirm=acme --now")
        .await
        .assert_failed()
        .assert_error_output_contains("was not dropped")
        .assert_error_output_contains("--now --no-backup");
    assert!(shop.file("acme").is_file());
    std::fs::remove_file(&backups).expect("removed");

    app.command("tenant:drop acme --confirm=acme --now")
        .await
        .assert_successful()
        .assert_output_contains("Dropped tenant: acme (backup ");
    assert!(!shop.file("acme").exists());
    assert_eq!(shop.backups("acme").len(), 1);

    app.command("tenant:create beta --domain=beta.test")
        .await
        .assert_successful();
    app.command("tenant:drop beta --confirm=beta --now --no-backup")
        .await
        .assert_successful()
        .assert_output_contains("no backup was made");
    assert!(!shop.file("beta").exists());
    assert!(shop.backups("beta").is_empty());
}

/// A restore that has passed its last check would put its file back after the drop, for a tenant
/// that is gone: no drop runs beside a backup or restore.
#[laravel::test]
async fn a_drop_waits_for_a_running_backup_or_restore() {
    let shop = Shop::new("locked");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful();
    app.command("tenant:schedule-drop acme --confirm=acme")
        .await
        .assert_successful();
    shop.central("UPDATE tenant_deletions SET purge_after = 1");
    let running = shop.work_on("acme");
    for command in [
        "tenant:drop acme --confirm=acme --now",
        "tenant:drop acme --confirm=acme --now --no-backup",
    ] {
        app.command(command)
            .await
            .assert_failed()
            .assert_error_output_contains("another backup or restore of tenant `acme` is running");
    }
    for command in [
        "tenant:purge-due --execute",
        "tenant:purge-due --execute --no-backup",
    ] {
        app.command(command)
            .await
            .assert_failed()
            .assert_output_contains("another backup or restore of tenant `acme` is running");
    }
    assert!(shop.file("acme").is_file());
    app.command("tenant:show acme").await.assert_successful();
    drop(running);
    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful();
    assert!(!shop.file("acme").exists());
}

/// A create that found somebody else's file is given up without that file.
#[laravel::test]
async fn giving_up_a_create_keeps_a_file_it_did_not_make() {
    let shop = Shop::new("foreign");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    let file = shop.file("acme");
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("a folder");
    std::fs::write(&file, "somebody else's data").expect("a file");
    shop.central(
        "INSERT INTO tenants (id, database, status, database_mode, db_engine, provisioning) \
         VALUES ('acme', 'tenant_acme', 'inactive', 'dedicated', 'sqlite', 1);
         INSERT INTO tenant_deletions (tenant_id, purge_after) VALUES ('acme', 1)",
    );
    // Neither the purge nor a drop with a backup takes a file that may be somebody else's.
    app.command("tenant:purge-due --execute --no-backup")
        .await
        .assert_failed();
    app.command("tenant:drop acme --confirm=acme --now")
        .await
        .assert_failed();
    app.command("tenant:show acme").await.assert_successful();
    app.command("tenant:drop acme --confirm=acme --now --no-backup")
        .await
        .assert_successful();
    app.command("tenant:show acme").await.assert_failed();
    let kept = std::fs::read_to_string(&file).expect("the file is still there");
    assert_eq!(kept, "somebody else's data");
    // The next tenant with this id is not due.
    app.command("tenant:purge-due")
        .await
        .assert_successful()
        .assert_output_contains("Nothing is due.");
}

/// The application's own domains are refused, whichever command names them.
#[laravel::test]
async fn a_central_domain_is_never_a_tenants() {
    let shop = Shop::new("central");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=central.test")
        .await
        .assert_failed()
        .assert_error_output_contains("central domain");
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful();
    app.command("tenant:domain:attach acme central.test")
        .await
        .assert_failed();
}

/// `tenancy:install` sets up every engine the crate serves.
#[laravel::test]
async fn the_installer_sets_up_every_engine() {
    let mut refused = Vec::new();
    for engine in ["mysql", "mariadb", "sqlite", "postgres"] {
        let shop = Shop::new(&format!("install-{engine}"));
        shop.is_an_application();
        let app = shop.application();
        let run = app
            .command(&format!("tenancy:install --engine={engine}"))
            .await;
        if !run.output().contains("created       src/tenancy.rs") {
            refused.push(engine);
        }
    }
    assert!(refused.is_empty(), "not set up: {refused:?}");
}

/// The steps it prints say how to open the Admin Console.
#[laravel::test]
async fn the_installer_names_the_console() {
    let shop = Shop::new("install-console");
    shop.is_an_application();
    let app = shop.application();
    app.command("tenancy:install")
        .await
        .assert_successful()
        .assert_output_contains("TenancyAdminProvider")
        .assert_output_contains("TENANCY_PRO_ADMIN=true");
}
