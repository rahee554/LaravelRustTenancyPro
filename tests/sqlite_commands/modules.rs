//! Migrating by id or all, and the module rules, by command.

use laravel::testing::MakesConsoleRequests;

use super::Shop;

/// `tenant:migrate` takes a tenant id, a host, or every tenant, and says how each one ended.
#[laravel::test]
async fn tenant_migrate_takes_an_id_or_all() {
    let shop = Shop::new("migrate");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:migrate --all")
        .await
        .assert_successful()
        .assert_output_contains("There are no tenants.");
    for id in ["acme", "beta", "gone"] {
        app.command(&format!("tenant:create {id} --domain={id}.test"))
            .await
            .assert_successful();
    }
    for refused in [
        "tenant:migrate",
        "tenant:migrate acme --all",
        "tenant:migrate acme --domain=acme.test",
        "tenant:migrate --domain=acme.test --all",
    ] {
        app.command(refused).await.assert_failed();
    }
    app.command("tenant:migrate ghost")
        .await
        .assert_failed()
        .assert_error_output_contains("no tenant `ghost`");
    for id in ["acme", "beta", "gone"] {
        app.command(&format!("tenant:module:enable {id} inventory"))
            .await
            .assert_successful();
    }
    app.command("tenant:migrate acme --dry-run")
        .await
        .assert_successful()
        .assert_output_contains("create_items_table");
    app.command("tenant:migrate acme")
        .await
        .assert_successful()
        .assert_output_contains("Pending after: none");

    // One tenant fails: the others are migrated all the same, and the run says so.
    std::fs::remove_file(shop.file("gone")).expect("removed");
    app.command("tenant:migrate --all")
        .await
        .assert_failed()
        .assert_output_contains("acme: up to date")
        .assert_output_contains("beta: migrated 1")
        .assert_output_contains("gone: FAILED")
        .assert_error_output_contains("1 of 3 tenants");
    app.command("tenant:migrate beta")
        .await
        .assert_successful()
        .assert_output_contains("Up to date");
}

/// The rules for modules can be read, tried and saved without the console's page.
#[laravel::test]
async fn module_rules_have_a_command() {
    let shop = Shop::new("rules");
    let app = shop.application();
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.command("tenant:create acme --domain=acme.test")
        .await
        .assert_successful();
    app.command("tenant:module:rules")
        .await
        .assert_successful()
        .assert_output_contains("inventory: request");
    // Without the console there is no table for the rules, and the command says so.
    #[cfg(not(feature = "admin-console"))]
    app.command("tenant:module:rules inventory=always --save")
        .await
        .assert_failed();
}
