//! What the tenants list says when it cannot read the open errors, and when its rows are old.

use laravel::db::col;

use super::ON;
use super::list::row;
use super::owner::Owner;
use crate::admin_console::tests::central;

const UNREAD: &str = "Open errors could not be read, so rows are not marked for them.";
const MISSING: &str = "<code>tenancy_error_log</code> is missing, or this login may not read it: run <code>migrate</code>";
const OFF: &str = "The error log is off";

async fn run(owner: &Owner, statement: &'static str) {
    let run = async || central().query(statement).statement().await.expect("runs");
    owner.site.app.scope(run).await;
}

/// The message stored for the tenant `acme`.
async fn message(owner: &Owner) -> Option<String> {
    let read = async || {
        let found = central()
            .table("tenancy_maintenance")
            .select(["message"])
            .filter(col("scope").eq("tenant:acme"))
            .first::<(Option<String>,)>()
            .await;
        found.expect("reads").expect("a row").0
    };
    owner.site.app.scope(read).await
}

#[laravel::test]
async fn a_missing_error_table_is_named_and_the_list_works() {
    let owner = Owner::new().await;
    owner.tenant("acme", "active", &[]).await;
    let page = owner.page("/tenants").await;
    for words in [UNREAD, MISSING, OFF] {
        assert!(!page.contains(words), "{words}");
    }
    run(&owner, "DROP TABLE tenancy_error_log").await;
    let page = owner.page("/tenants").await;
    assert!(page.contains(MISSING) && !page.contains(UNREAD), "{page}");
    let acme = row(&page, "acme");
    assert!(acme.contains("Start maintenance") && acme.contains("Back up"));
}

#[laravel::test]
async fn an_unreadable_error_table_is_said_and_the_list_works() {
    let owner = Owner::new().await;
    owner.tenant("acme", "active", &[]).await;
    run(&owner, "DROP TABLE tenancy_error_log").await;
    // The table is there, but the count needs `solved_at`.
    let broken = "CREATE TABLE tenancy_error_log (id INTEGER PRIMARY KEY, tenant_id VARCHAR(64))";
    run(&owner, broken).await;
    let page = owner.page("/tenants").await;
    assert!(page.contains(UNREAD) && !page.contains(MISSING), "{page}");
    assert!(!page.contains("solved_at") && !page.contains("no such column"));
    let acme = row(&page, "acme");
    assert!(acme.contains("Start maintenance") && acme.contains("Back up"));
}

#[laravel::test]
async fn the_list_says_when_the_error_log_is_off() {
    let mut owner = Owner::new().await;
    owner.tenant("acme", "active", &[]).await;
    let mut env = ON.to_vec();
    env.push(("TENANCY_PRO_ERROR_LOG", "false"));
    let app = owner.site.scratch.app_with_world(&env, &owner.world);
    app.boot().await.expect("boots");
    owner.site.app = app;
    let page = owner.page("/tenants").await;
    assert!(page.contains(OFF) && !page.contains(UNREAD), "{page}");
}

#[laravel::test]
async fn an_old_list_does_not_wipe_anothers_maintenance_message() {
    let owner = Owner::new().await;
    owner.tenant("acme", "active", &[]).await;
    let path = "/tenants/acme/maintenance";
    let first = [("state", "on"), ("message", "Back at noon")];
    let response = owner.post(path, &first).await;
    assert_eq!(response.status().as_u16(), 303, "{}", response.text());

    // Another operator's list still shows "Start maintenance".
    let response = owner.post(path, &[("state", "on"), ("from", "list")]).await;
    assert_eq!(response.status().as_u16(), 303, "{}", response.text());
    assert_eq!(message(&owner).await.as_deref(), Some("Back at noon"));
    let to = response.header("location").expect("an address").to_owned();
    assert!(
        to.ends_with("/tenants?done=maintenance-kept&tenant=acme"),
        "{to}"
    );
    let page = owner
        .page("/tenants?done=maintenance-kept&tenant=acme")
        .await;
    assert!(page.contains("Maintenance was already on for"), "{page}");
    assert_eq!(owner.site.audited("tenant.maintenance_on", "done").await, 1);

    // The form of the tenant's page still changes the message.
    let second = [("state", "on"), ("message", "Back at two")];
    owner.post(path, &second).await;
    assert_eq!(message(&owner).await.as_deref(), Some("Back at two"));
}
