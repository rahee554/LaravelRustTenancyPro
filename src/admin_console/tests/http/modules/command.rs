//! `tenant:module:rules` beside the Modules page: the same rules, revision and audit log.

use laravel::testing::MakesConsoleRequests;

use super::*;

#[laravel::test]
async fn the_command_previews_then_saves_audits_and_applies() {
    let (site, _world, _cookie, _token) = shop().await;
    site.app
        .command("tenant:module:rules extra=always sales=default")
        .await
        .assert_successful()
        .assert_output_contains("extra: request -> always")
        .assert_output_contains("sales: request -> default")
        .assert_output_contains("acme: would get extra")
        .assert_output_contains("nothing was saved");
    assert_eq!(site.count("tenancy_admin_defaults").await, 0);
    assert_eq!(site.count("tenant_modules").await, 0);
    assert_eq!(site.audited("module.rules", "started").await, 0);

    site.app
        .command("tenant:module:rules extra=always sales=default --save --by=bob")
        .await
        .assert_successful()
        .assert_output_contains("acme: turned on extra");
    // Two rules and the revision; one row for each rule that changed, before and after.
    assert_eq!(site.count("tenancy_admin_defaults").await, 3);
    assert_eq!(site.count("tenant_modules").await, 1);
    assert_eq!(site.audited("module.rules", "started").await, 2);
    assert_eq!(site.audited("module.rules", "done").await, 2);

    // A module that is not named keeps its rule, and saving again finds nothing to do.
    site.app
        .command("tenant:module:rules sales=request --save")
        .await
        .assert_successful();
    site.app
        .command("tenant:module:rules")
        .await
        .assert_successful()
        .assert_output_contains("extra: always")
        .assert_output_contains("sales: request");
    for refused in ["core=always", "nope=always", "extra=sometimes", "extra"] {
        site.app
            .command(&format!("tenant:module:rules {refused} --save"))
            .await
            .assert_failed();
    }
    assert_eq!(site.count("tenancy_admin_defaults").await, 2);
}

/// The page was opened before the command saved: its form must not undo the command's rules.
#[laravel::test]
async fn a_page_opened_before_the_command_saves_nothing() {
    let (site, _world, cookie, token) = shop().await;
    site.app
        .command("tenant:module:rules extra=always --save")
        .await
        .assert_successful();
    let (status, _) = save(&site, &cookie, &token, KEY, "0", &ALL).await;
    assert_eq!(status, 409);
    site.app
        .command("tenant:module:rules")
        .await
        .assert_output_contains("sales: request");
}
