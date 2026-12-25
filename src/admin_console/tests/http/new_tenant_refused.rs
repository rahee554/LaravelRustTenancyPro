//! Who may not create a tenant, what may not be typed, and that no secret appears.

use laravel::testing::MakesHttpRequests;

use super::owner::{ACME, Owner};
use super::secrets::Log;
use super::{BASE, COOKIE, ORIGIN, TOKEN, ViaProxy as _};
use crate::admin_console::role::AdminRole;
use crate::admin_console::tests::central;
use crate::admin_console::tests::world_create::PASSWORD;

#[laravel::test]
async fn only_an_owner_creates_or_edits() {
    let owner = Owner::new().await;
    let key = owner.key().await;
    let mut form = vec![("request", key.as_str())];
    form.extend_from_slice(&ACME);
    for role in [AdminRole::Viewer, AdminRole::Operator] {
        owner.become_role(role).await;
        assert_eq!(owner.get("/tenants/new").await.status().as_u16(), 403);
        let list = owner.page("/tenants").await;
        assert!(!list.contains("New tenant"), "{list}");
        for path in [
            "/tenants/new",
            "/tenants/acme/name",
            "/tenants/acme/domains",
            "/tenants/acme/domains/remove",
            "/tenants/acme/domains/primary",
            "/tenants/acme/abandon",
        ] {
            let response = owner.post(path, &form).await;
            assert_eq!(response.status().as_u16(), 403, "{path} {role:?}");
        }
    }
    assert_eq!(owner.site.count("tenants").await, 0);
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 0);
}

#[laravel::test]
async fn without_the_token_or_from_elsewhere_nothing_is_created() {
    let owner = Owner::new().await;
    let key = owner.key().await;
    for (origin, token) in [
        (ORIGIN, ""),
        (ORIGIN, "made-up"),
        ("https://acme.admin.test", owner.token.as_str()),
        ("null", owner.token.as_str()),
    ] {
        let mut form = vec![("csrf", token), ("request", key.as_str())];
        form.extend_from_slice(&ACME);
        let response = owner
            .site
            .app
            .post(format!("{BASE}/tenants/new").as_str())
            .via_proxy()
            .header("origin", origin)
            .cookie(COOKIE, &owner.cookie)
            .form(&form)
            .await;
        assert_eq!(response.status().as_u16(), 403, "{origin} {token}");
    }
    // The right token, but no key or a made-up one.
    for key in ["", "short"] {
        let mut form = vec![("request", key)];
        form.extend_from_slice(&ACME);
        let response = owner.post("/tenants/new", &form).await;
        assert_eq!(response.status().as_u16(), 422);
    }
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 0);
    assert_eq!(owner.site.count("tenants").await, 0);
}

#[laravel::test]
async fn refused_values_stay_and_are_explained_beside_the_field() {
    let owner = Owner::new().await;
    owner
        .site
        .app
        .scope(async || {
            let domains = ["taken.example"];
            owner
                .world
                .tenant("globex", "Globex", "active", &domains, None)
                .await;
        })
        .await;
    let long = "a".repeat(65);
    // A valid id, but no database name can hold it.
    let nearly = "a".repeat(60);
    let ids = [
        "",
        "Acme",
        "a b",
        "../x",
        "-x",
        "con",
        "www",
        "new",
        "globex",
        "\"><script>alert(1)</script>",
        long.as_str(),
        nearly.as_str(),
    ];
    for id in ids {
        let fields = [("id", id), ("name", "Kept"), ("domain", "fresh.example")];
        let response = owner.create(&fields).await;
        assert_eq!(response.status().as_u16(), 422, "{id}");
        let text = response.text();
        assert!(text.contains("id=\"id-error\""), "{id}: {text}");
        assert!(text.contains("value=\"Kept\""), "{id}: {text}");
        assert!(text.contains("value=\"fresh.example\""), "{id}: {text}");
        assert!(!text.contains("<script>alert"), "{text}");
    }
    let wide = format!("{0}.{0}.example", "a".repeat(60));
    for domain in [
        "",
        "https://acme.example",
        "acme.example/path",
        "a b.example",
        "taken.example",
        "TAKEN.example",
        // The console's own host and the other central domains.
        "admin.test",
        "admin.example.com",
        "localhost",
        "\"><script>alert(1)</script>",
        wide.as_str(),
    ] {
        let fields = [("id", "acme"), ("domain", domain)];
        let response = owner.create(&fields).await;
        assert_eq!(response.status().as_u16(), 422, "{domain}");
        let text = response.text();
        assert!(text.contains("id=\"domain-error\""), "{domain}: {text}");
        assert!(text.contains("value=\"acme\""), "{domain}: {text}");
        assert!(!text.contains("<script>alert"), "{text}");
    }
    let name = "a".repeat(101);
    for name in [name.as_str(), "two\nlines"] {
        let fields = [("id", "acme"), ("name", name), ("domain", "acme.example")];
        let response = owner.create(&fields).await;
        assert_eq!(response.status().as_u16(), 422);
        assert!(response.text().contains("id=\"name-error\""));
    }
    // A server nobody registered.
    let fields = [("id", "acme"), ("domain", "a.example"), ("server", "db9")];
    assert_eq!(owner.create(&fields).await.status().as_u16(), 422);
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 0);
    assert_eq!(owner.site.count("tenants").await, 1);
}

#[laravel::test]
async fn a_failure_with_a_password_in_it_shows_it_nowhere() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let owner = Owner::new().await;
    std::fs::write(owner.world.base.join("broken"), b"").expect("a file");
    let started = owner.create(&ACME).await;
    let mut outputs = vec![started.text(), owner.ended(&started).await.1];
    let job = started.header("location").expect("an address");
    let (_, job) = job.split_once("/tenants/new/").expect("a job");
    for path in ["/jobs", "/audit", "/tenants", "/tenants/new"] {
        outputs.push(owner.page(path).await);
    }
    outputs.push(owner.page(&format!("/jobs/{job}")).await);
    outputs.push(owner.page(&format!("/jobs/{job}/state")).await);
    let stored = owner
        .site
        .app
        .scope(async || {
            let conn = central();
            let audit = conn
                .table("tenancy_admin_audit")
                .select(["action", "target", "detail"])
                .get::<(String, String, String)>()
                .await
                .expect("reads");
            let items = conn
                .table("tenancy_admin_job_items")
                .select(["target", "message"])
                .get::<(String, String)>()
                .await
                .expect("reads");
            let jobs = conn
                .table("tenancy_admin_jobs")
                .select(["options"])
                .get::<(String,)>()
                .await
                .expect("reads");
            format!("{audit:?} {items:?} {jobs:?}")
        })
        .await;
    assert!(stored.contains("tenant.create"), "{stored}");
    outputs.push(stored);
    outputs.push(log.0.lock().expect("not poisoned").clone());
    for output in &outputs {
        for secret in [PASSWORD, "db.internal", TOKEN, owner.site.secret.expose()] {
            assert!(!output.contains(secret), "{output}");
        }
    }
}

#[laravel::test]
async fn without_an_audit_row_no_tenant_is_created_or_changed() {
    let owner = Owner::new().await;
    let key = owner.key().await;
    owner
        .site
        .app
        .scope(async || {
            owner
                .world
                .tenant("globex", "Globex", "active", &["globex.example"], None)
                .await;
            central()
                .query("DROP TABLE tenancy_admin_audit")
                .statement()
                .await
                .expect("drops");
        })
        .await;
    let mut form = vec![("request", key.as_str())];
    form.extend_from_slice(&ACME);
    let created = owner.post("/tenants/new", &form).await;
    assert_eq!(created.status().as_u16(), 500);
    let named = [("name", "Other")];
    let renamed = owner.post("/tenants/globex/name", &named).await;
    assert_eq!(renamed.status().as_u16(), 500);
    let domain = [("domain", "more.example")];
    let added = owner.post("/tenants/globex/domains", &domain).await;
    assert_eq!(added.status().as_u16(), 500);
    assert_eq!(owner.site.count("tenants").await, 1);
    assert_eq!(owner.site.count("domains").await, 1);
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 0);
    assert!(owner.page("/tenants/globex").await.contains("Globex"));
}
