//! The console's commands.

use laravel::testing::MakesConsoleRequests;

use super::Site;
use crate::admin_console::tests::Scratch;
use crate::admin_console::tests::central;
use crate::admin_console::token::{AdminToken, check};
use laravel::db::{Values, col};

#[laravel::test]
async fn the_token_command_prints_a_usable_value_while_the_console_is_off() {
    let scratch = Scratch::new();
    let app = scratch.migrated().await;
    // Operator commands need the token; making one does not.
    app.command("tenancy:admin-operator carol --role=viewer")
        .await
        .assert_failed();
    let run = app.command("tenancy:admin-token").await;
    run.assert_successful();
    let value = run
        .output()
        .lines()
        .find_map(|line| line.trim().strip_prefix("TENANCY_PRO_ADMIN_TOKEN="))
        .expect("the variable and its value");
    let token: AdminToken = value.parse().expect("infallible");
    assert_eq!(check(&token), Ok(()));
}

#[laravel::test]
async fn operators_are_made_listed_and_disabled() {
    let site = Site::new().await;
    for command in [
        "tenancy:admin-operator carol --role=viewer",
        "tenancy:admin-operator carol --disable",
        "tenancy:admin-operator carol --enable",
    ] {
        site.app.command(command).await.assert_successful();
    }
    let list = site.app.command("tenancy:admin-operator --list").await;
    list.assert_output_contains("carol  viewer  enabled");
    for command in [
        "tenancy:admin-operator carol --role=admin",
        "tenancy:admin-operator Carol --role=viewer",
        "tenancy:admin-operator nobody --disable",
    ] {
        site.app.command(command).await.assert_failed();
    }
    assert_eq!(site.audited("operator.save", "done").await, 1);
    assert_eq!(site.audited("operator.disable", "done").await, 1);
}

#[laravel::test]
async fn a_link_needs_a_code_and_a_wrong_code_enrols_nothing() {
    let site = Site::new().await;
    site.app
        .command("tenancy:admin-operator carol --role=viewer")
        .await
        .assert_successful();
    site.app
        .command("tenancy:admin-link carol")
        .await
        .assert_failed();
    site.app
        .command("tenancy:admin-totp carol")
        .expects_question("Code from the authenticator app", "not-a-code")
        .await
        .assert_failed();
    assert_eq!(site.count("tenancy_admin_factors").await, 1);
    assert_eq!(site.count("tenancy_admin_sign_ins").await, 0);
}

#[laravel::test]
async fn sessions_are_listed_and_ended() {
    let site = Site::new().await;
    site.sign_in().await;
    let list = site.app.command("tenancy:admin-sessions").await;
    list.assert_output_contains("alice");
    site.app
        .command("tenancy:admin-sessions --end=alice")
        .await
        .assert_successful();
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);

    // The first sign-in used this code's time step, so it is given back.
    site.allow_the_code_again().await;
    site.sign_in().await;
    let (selector, key) = site.link().await;
    site.app
        .command("tenancy:admin-sessions --end-all")
        .await
        .assert_successful();
    assert_eq!(site.count("tenancy_admin_sessions").await, 0);
    assert_eq!(site.count("tenancy_admin_sign_ins").await, 0);
    site.allow_the_code_again().await;
    let late = site.submit(&selector, &key, &site.code()).await;
    assert_eq!(late.status().as_u16(), 404);
}

#[laravel::test]
async fn a_row_changed_by_hand_is_no_operator_until_it_is_sealed_again() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    site.app
        .scope(async || {
            central()
                .table("tenancy_admin_operators")
                .filter(col("name").eq("alice"))
                .update(Values::new().set("role", "viewer"))
                .await
                .expect("updates");
        })
        .await;
    let url = format!("{}/tenants", super::BASE);
    let page = site.get(&url, Some(&cookie)).await;
    assert_eq!(page.status().as_u16(), 404);
    for command in [
        "tenancy:admin-link alice",
        "tenancy:admin-operator alice --role=owner",
    ] {
        site.app.command(command).await.assert_failed();
    }
    let list = site.app.command("tenancy:admin-operator --list").await;
    list.assert_output_contains("alice  viewer  enabled  NOT SEALED");
    let question = "Type seal if every name and role above is right";
    site.app
        .command("tenancy:admin-operator --reseal")
        .expects_question(question, "no")
        .await
        .assert_failed();
    assert_eq!(site.get(&url, Some(&cookie)).await.status().as_u16(), 404);
    site.app
        .command("tenancy:admin-operator --reseal")
        .expects_question(question, "seal")
        .await
        .assert_successful();
    assert_eq!(site.get(&url, Some(&cookie)).await.status().as_u16(), 200);
    assert_eq!(site.audited("operator.reseal", "done").await, 1);
}

impl Site {
    /// Forgets which time step was used last.
    async fn allow_the_code_again(&self) {
        self.app
            .scope(async || {
                central()
                    .table("tenancy_admin_factors")
                    .filter(col("operator").eq("alice"))
                    .update(Values::new().set("last_step", 0i64))
                    .await
                    .expect("updates");
            })
            .await;
    }
}

#[laravel::test]
async fn a_new_link_is_recorded_under_whoever_asked() {
    let site = Site::new().await;
    site.link().await;
    site.app
        .command("tenancy:admin-link alice")
        .await
        .assert_successful();
    for actor in ["application", "cli"] {
        let rows = site
            .app
            .scope(async || {
                central()
                    .table("tenancy_admin_audit")
                    .filter(col("action").eq("link.create"))
                    .filter(col("actor").eq(actor))
                    .count()
                    .await
                    .expect("counts")
            })
            .await;
        assert_eq!(rows, 1, "{actor}");
    }
}
