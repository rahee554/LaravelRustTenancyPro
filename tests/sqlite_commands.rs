//! Every tenant command in an application whose tenants are SQLite files only, wired as
//! `docs/GUIDE.md` says: `TenancyModules::with_backend`, a registered engine, and nothing else.
//! Real files, no server.
//!
//! `cargo test --features sqlite,laravel --test sqlite_commands`

#![cfg(all(feature = "sqlite", feature = "laravel"))]

#[path = "sqlite_commands/app.rs"]
mod app;
#[path = "sqlite_commands/drops.rs"]
mod drops;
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
        "tenant:maintenance status",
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
