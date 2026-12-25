//! The Homepage tab: the switch, the form, the preview, two editors, and the owner's default.

use laravel::testing::TestResponse;

use super::{BASE, Site};
use crate::admin_console::homepage::central;
use crate::admin_console::store::defaults;
use crate::admin_console::tests::central as database;
use crate::lifecycle::TenantCreated;
use crate::site::Record;
use crate::tenant::{TenantId, TenantStatus};

const TAB: &str = "/tenants/acme/homepage";

struct Editor {
    site: Site,
    cookie: String,
    token: String,
}

async fn editor() -> Editor {
    let (site, world) = Site::with_world(&[]).await;
    site.app
        .scope(async || {
            world
                .tenant("acme", "Acme <Anvils>", "active", &["acme.test"], None)
                .await;
        })
        .await;
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    Editor {
        site,
        cookie,
        token,
    }
}

impl Editor {
    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> TestResponse {
        let mut form = vec![("csrf", self.token.as_str())];
        form.extend_from_slice(fields);
        let url = format!("{BASE}{path}");
        self.site.post(&url, &form, Some(&self.cookie)).await
    }

    async fn page(&self, path: &str) -> String {
        let url = format!("{BASE}{path}");
        let response = self.site.get(&url, Some(&self.cookie)).await;
        assert_eq!(response.status().as_u16(), 200, "{}", response.text());
        response.text()
    }

    async fn record(&self) -> Record {
        self.site
            .app
            .scope(async || central().read("acme").await.expect("reads"))
            .await
            .expect("the tenant")
    }
}

fn page_of<'a>(revision: &'a str, title: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("action", "save"),
        ("revision", revision),
        ("title", title),
        ("primary", "#111111"),
        ("background", "#fff"),
        ("logo", ""),
    ]
}

#[laravel::test]
async fn one_click_turns_it_on_and_off_and_is_audited() {
    let editor = editor().await;
    assert!(!editor.record().await.on);
    let path = format!("{TAB}/switch");
    let on = editor.post(&path, &[("state", "on")]).await;
    assert_eq!(on.status().as_u16(), 303, "{}", on.text());
    assert!(editor.record().await.on);
    assert!(editor.page(TAB).await.contains("The homepage is on."));
    editor.post(&path, &[("state", "off")]).await;
    assert!(!editor.record().await.on);
    assert_eq!(editor.site.audited("tenant.homepage_on", "done").await, 1);
    assert_eq!(editor.site.audited("tenant.homepage_off", "done").await, 1);
}

#[laravel::test]
async fn a_save_is_stored_and_hostile_text_is_never_markup() {
    let editor = editor().await;
    let title = "</title><script>alert(1)</script>";
    let mut form = page_of("0", title);
    form.push(("heading[]", "\"><img src=x onerror=a()>"));
    form.push(("body[]", "</textarea><script>b()</script>"));
    let saved = editor.post(TAB, &form).await;
    assert_eq!(saved.status().as_u16(), 303, "{}", saved.text());
    let record = editor.record().await;
    assert_eq!((record.revision, record.draft.title.as_str()), (1, title));
    let tab = editor.page(TAB).await;
    assert!(
        !tab.contains("<script>") && !tab.contains("<img src=x"),
        "{tab}"
    );

    form[0].1 = "preview";
    form[1].1 = "1";
    let preview = editor.post(TAB, &form).await;
    assert_eq!(preview.status().as_u16(), 200);
    let policy = preview
        .header("content-security-policy")
        .unwrap_or_default();
    assert!(
        policy.contains("sandbox") && !policy.contains("script-src"),
        "{policy}"
    );
    assert!(!preview.text().contains("<script>"), "{}", preview.text());
    assert_eq!(editor.record().await.revision, 1, "a preview saves nothing");
}

#[laravel::test]
async fn a_refused_field_keeps_what_was_typed_and_stores_nothing() {
    let editor = editor().await;
    let mut form = page_of("0", "Kept title");
    form[3].1 = "red;}</style>";
    form[5].1 = "../bravo/files/logo.png";
    let refused = editor.post(TAB, &form).await;
    assert_eq!(refused.status().as_u16(), 422);
    let text = refused.text();
    for part in [
        "Kept title",
        "red;}&lt;/style&gt;",
        "../bravo/files/logo.png",
        "primary-error",
        "logo-error",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(editor.record().await.revision, 0);
}

#[laravel::test]
async fn the_second_of_two_editors_is_told_and_nothing_is_lost() {
    let editor = editor().await;
    let first = editor.post(TAB, &page_of("0", "First wins")).await;
    assert_eq!(first.status().as_u16(), 303);
    let second = editor.post(TAB, &page_of("0", "Second typed")).await;
    assert_eq!(second.status().as_u16(), 409);
    let text = second.text();
    assert!(
        text.contains("First wins") && text.contains("Second typed"),
        "{text}"
    );
    assert!(text.contains("name=\"revision\" value=\"1\""), "{text}");
    assert_eq!(editor.record().await.draft.title, "First wins");
    assert_eq!(
        editor.site.audited("tenant.homepage_save", "failed").await,
        1
    );
}

#[laravel::test]
async fn sections_are_added_and_removed_without_saving() {
    let editor = editor().await;
    let mut form = page_of("0", "Typed");
    form[0].1 = "add";
    let added = editor.post(TAB, &form).await.text();
    assert!(
        added.contains("Section 1") && added.contains("Typed"),
        "{added}"
    );
    form[0].1 = "remove-0";
    form.push(("heading[]", "gone"));
    form.push(("body[]", "gone too"));
    let removed = editor.post(TAB, &form).await.text();
    assert!(!removed.contains("Section 1"), "{removed}");
    assert_eq!(editor.record().await.revision, 0);
}

/// Fails with the console's ordinary 16 KiB form limit.
#[laravel::test]
async fn the_largest_homepage_fits_the_form() {
    let editor = editor().await;
    let body = "é".repeat(crate::site::MAX_BODY_CHARS);
    let mut form = page_of("0", "Big");
    for _ in 0..crate::site::MAX_SECTIONS {
        form.push(("heading[]", "H"));
        form.push(("body[]", &body));
    }
    let saved = editor.post(TAB, &form).await;
    assert_eq!(saved.status().as_u16(), 303, "{}", saved.text());
    let sections = editor.record().await.draft.sections;
    assert_eq!(sections.len(), crate::site::MAX_SECTIONS);
}

#[laravel::test]
async fn the_owners_default_applies_to_a_new_tenant() {
    let editor = editor().await;
    let created = async || {
        editor
            .site
            .app
            .scope(async || {
                let id = TenantId::new("acme").expect("an id");
                let event = TenantCreated::new(&id, TenantStatus::Inactive);
                let _ = crate::lifecycle::fire(event).await;
            })
            .await;
    };
    created().await;
    assert!(!editor.record().await.on, "off until an owner says so");
    let set = editor
        .post("/homepage-default", &[("homepage", "on")])
        .await;
    assert_eq!(set.status().as_u16(), 303, "{}", set.text());
    let stored = editor
        .site
        .app
        .scope(async || defaults::is_on(&database(), defaults::NEW_HOMEPAGE).await)
        .await;
    assert!(stored.expect("reads"));
    created().await;
    let record = editor.record().await;
    assert!(record.on);
    assert_eq!(record.draft.title, "Acme <Anvils>");
}
