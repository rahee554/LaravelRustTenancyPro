//! The module pages and their forms.

mod command;
mod migrate;

use std::time::Duration;

use laravel::db::col;

use super::super::modules::app;
use super::super::world::{SHOP, World};
use super::*;
use crate::admin_console::store::jobs as store;

/// A signed-in console over the made-up tenants with modules.
async fn shop() -> (Site, World, String, String) {
    let scratch = Scratch::new();
    let secret = totp::new_secret().expect("a secret");
    let setup = scratch.migrated().await;
    setup
        .scope(async || add_operator("alice", AdminRole::Owner, &secret).await)
        .await;
    let world = World::new(&scratch.0, &[]);
    let application = app(&scratch, &ON, &world);
    application.boot().await.expect("boots");
    application
        .scope(async || {
            world
                .tenant("acme", "Acme", "active", &["acme.example.com"], Some(&SHOP))
                .await;
        })
        .await;
    let site = Site {
        app: application,
        secret,
        scratch,
    };
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    (site, world, cookie, token)
}

#[laravel::test]
async fn without_modules_the_page_says_how_to_add_them() {
    let site = Site::new().await;
    let cookie = site.sign_in().await;
    let page = site.get(&format!("{BASE}/modules"), Some(&cookie)).await;
    assert_eq!(page.status().as_u16(), 200);
    assert!(page.text().contains("TenancyModules"), "{}", page.text());
}

#[laravel::test]
async fn a_module_is_turned_on_with_what_it_needs_and_audited() {
    let (site, _world, cookie, token) = shop().await;
    let url = format!("{BASE}/tenants/acme/modules");
    let page = site.get(&url, Some(&cookie)).await.text();
    assert!(page.contains("Also turns on stock"), "{page}");
    let form = [("csrf", token.as_str()), ("module", "sales"), ("on", "1")];
    let done = site.post(&url, &form, Some(&cookie)).await;
    assert_eq!(done.status().as_u16(), 303, "{}", done.text());
    assert_eq!(site.count("tenant_modules").await, 2);
    assert_eq!(site.audited("module.on", "done").await, 1);
    let page = site.get(&url, Some(&cookie)).await.text();
    assert!(
        page.contains("Cannot be turned off: sales needs it."),
        "{page}"
    );

    let form = [("csrf", token.as_str()), ("module", "stock"), ("on", "0")];
    let refused = site.post(&url, &form, Some(&cookie)).await;
    assert_eq!(refused.status().as_u16(), 422);
    let hostile = "<script>x</script>";
    let form = [("csrf", token.as_str()), ("module", hostile), ("on", "1")];
    let refused = site.post(&url, &form, Some(&cookie)).await;
    assert_eq!(refused.status().as_u16(), 422);
    assert!(!refused.text().contains(hostile));
    assert_eq!(site.count("tenant_modules").await, 2);
}

const KEY: &str = "kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk";
const OTHER: &str = "oooooooooooooooooooooooooooooooooooooooooooooooo";
const ALL: [(&str, &str); 3] = [
    ("rules[extra]", "always"),
    ("rules[sales]", "default"),
    ("rules[stock]", "request"),
];

/// Posts the rules form: the status and `Location`.
async fn save(
    site: &Site,
    cookie: &str,
    token: &str,
    key: &str,
    revision: &str,
    rules: &[(&str, &str)],
) -> (u16, String) {
    let mut form = vec![("csrf", token), ("request", key), ("revision", revision)];
    form.extend_from_slice(rules);
    let url = format!("{BASE}/modules/rules");
    let done = site.post(&url, &form, Some(cookie)).await;
    let location = done.header("location").unwrap_or_default().to_owned();
    (done.status().as_u16(), location)
}

/// Waits for the job at `location` to end.
async fn ended(site: &Site, cookie: &str, location: &str) {
    let (_, path) = location.split_once("/jobs/").expect("a job's address");
    let url = format!("{BASE}/jobs/{path}/state");
    for _ in 0..200 {
        let state = site.get(&url, Some(cookie)).await.text();
        if state.contains("\"open\":false") {
            return;
        }
        laravel::task::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job did not end");
}

#[laravel::test]
async fn a_half_sent_or_stale_rules_form_saves_and_deletes_nothing() {
    let (site, _world, cookie, token) = shop().await;
    let (status, to) = save(&site, &cookie, &token, KEY, "0", &ALL).await;
    assert_eq!(status, 303);
    ended(&site, &cookie, &to).await;
    // The two rules that are not "only on request", and the revision.
    assert_eq!(site.count("tenancy_admin_defaults").await, 3);
    assert_eq!(site.audited("module.rules", "done").await, 1);

    let unknown = [ALL[0], ALL[1], ("rules[nope]", "always")];
    for rules in [&[][..], &ALL[..2], &unknown[..]] {
        let (status, _) = save(&site, &cookie, &token, OTHER, "1", rules).await;
        assert_eq!(status, 422, "{rules:?}");
    }
    // Another owner who opened the page before the first one saved.
    let (status, _) = save(&site, &cookie, &token, OTHER, "0", &ALL).await;
    assert_eq!(status, 409);
    assert_eq!(site.count("tenancy_admin_defaults").await, 3);
}

#[laravel::test]
async fn every_tenant_takes_the_ones_that_lack_it_and_says_what_is_left() {
    let (site, world, cookie, token) = shop().await;
    site.app
        .scope(async || {
            let domains = ["beta.example.com"];
            world
                .tenant("beta", "Beta", "suspended", &domains, Some(&SHOP))
                .await;
        })
        .await;
    let (status, to) = save(&site, &cookie, &token, KEY, "0", &ALL).await;
    assert_eq!(status, 303);
    ended(&site, &cookie, &to).await;
    // acme, and the suspended beta.
    assert_eq!(site.count("tenancy_admin_job_items").await, 2);
    // The same form sent twice leads to its job.
    let (status, again) = save(&site, &cookie, &token, KEY, "0", &ALL).await;
    assert_eq!((status, again), (303, to));

    site.app
        .scope(async || {
            let domains = ["gamma.example.com"];
            world
                .tenant("gamma", "Gamma", "active", &domains, Some(&SHOP))
                .await;
        })
        .await;
    let page = site.get(&format!("{BASE}/modules"), Some(&cookie)).await;
    assert!(page.text().contains("module: 1."), "{}", page.text());
}

#[laravel::test]
async fn rules_saved_while_the_tenants_are_busy_are_said_to_wait() {
    let (site, _world, cookie, token) = shop().await;
    site.app
        .scope(async || {
            let id = "j".repeat(26);
            let job = store::NewJob {
                id: &id,
                request_key: &id,
                kind: "backup",
                actor: "alice",
                options: "",
                stop_on_failure: false,
                now: now(),
            };
            store::insert(&central(), &job, &["acme".to_owned()], &[])
                .await
                .expect("a job");
        })
        .await;
    let url = format!("{BASE}/modules/rules");
    let mut form = vec![
        ("csrf", token.as_str()),
        ("request", KEY),
        ("revision", "0"),
    ];
    form.extend_from_slice(&ALL);
    let done = site.post(&url, &form, Some(&cookie)).await;
    assert_eq!(done.status().as_u16(), 409);
    assert!(done.text().contains("not yet applied"), "{}", done.text());
    assert_eq!(site.count("tenancy_admin_defaults").await, 3);
}

#[laravel::test]
async fn a_suspended_tenant_gets_an_every_tenant_module() {
    let (site, world, cookie, token) = shop().await;
    site.app
        .scope(async || {
            let domains = ["beta.example.com"];
            world
                .tenant("beta", "Beta", "suspended", &domains, Some(&SHOP))
                .await;
        })
        .await;
    let (status, to) = save(&site, &cookie, &token, KEY, "0", &ALL).await;
    assert_eq!(status, 303);
    ended(&site, &cookie, &to).await;
    let has = site
        .app
        .scope(async || {
            central()
                .table("tenant_modules")
                .filter(col("tenant_id").eq("beta"))
                .filter(col("module_key").eq("extra"))
                .count()
                .await
                .expect("counts")
        })
        .await;
    assert_eq!(has, 1);
}
