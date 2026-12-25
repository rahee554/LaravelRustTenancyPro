//! Creating tenants in the console, on SQLite files, with the crate's own create steps.

use super::COOKIE;
use super::owner::{ACME, Owner, key_in};
use crate::admin_console::auth::totp;
use crate::admin_console::tests::central;
use crate::admin_console::tests::world_create::{PASSWORD, file};
use crate::admin_console::{now, registry};
use crate::tenant::TenantId;

#[laravel::test]
async fn an_owner_creates_a_tenant_with_its_database_and_name() {
    let owner = Owner::new().await;
    let list = owner.page("/tenants").await;
    assert!(list.contains("New tenant"), "{list}");
    let form = owner.page("/tenants/new").await;
    // No server is registered, so none is offered, and nothing secret is asked for.
    assert!(!form.contains("<select"), "{form}");
    assert!(!form.contains("type=\"password\""), "{form}");

    let (status, to) = owner.ended(&owner.create(&ACME).await).await;
    assert_eq!(status, 303, "{to}");
    assert!(to.ends_with("/tenants/acme"), "{to}");
    let id = TenantId::new("acme").expect("an id");
    assert!(file(&owner.world.base, &id).is_file());
    let stored = owner.stored("acme").await;
    let expected = (Some("Acme Ltd".to_owned()), "inactive".to_owned(), false);
    assert_eq!(stored, Some(expected));
    let page = owner.page("/tenants/acme").await;
    for part in ["Acme Ltd", "acme.example", "tenant_acme"] {
        assert!(page.contains(part), "{part}: {page}");
    }
    let database = owner.page("/tenants/acme/database").await;
    assert!(database.contains("customers"), "{database}");
    assert_eq!(owner.site.audited("tenant.create", "started").await, 1);
    assert_eq!(owner.site.audited("tenant.create", "done").await, 1);

    // The console's own actions work on it too, without a `TenantAdmin` of the application.
    let active = owner
        .post("/tenants/acme/status", &[("to", "active")])
        .await;
    assert_eq!(active.status().as_u16(), 303, "{}", active.text());
}

#[laravel::test]
async fn a_double_submit_and_a_reload_create_one_tenant() {
    let owner = Owner::new().await;
    let key = owner.key().await;
    let mut form = vec![("request", key.as_str())];
    form.extend_from_slice(&ACME);
    let first = owner.post("/tenants/new", &form).await;
    let second = owner.post("/tenants/new", &form).await;
    assert_eq!(first.header("location"), second.header("location"));
    let (status, _) = owner.ended(&first).await;
    assert_eq!(status, 303);
    // Sent once more when the tenant exists: still the same run.
    let third = owner.post("/tenants/new", &form).await;
    assert_eq!(first.header("location"), third.header("location"));
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 1);
    assert_eq!(owner.site.count("tenants").await, 1);
    assert_eq!(owner.site.count("domains").await, 1);
}

#[laravel::test]
async fn a_create_needs_a_fresh_code_and_keeps_what_was_typed() {
    let mut owner = Owner::new().await;
    owner.age_the_code().await;
    let form = owner.page("/tenants/new").await;
    assert!(form.contains("name=\"code\""), "{form}");
    let wrong = owner.site.wrong_code();
    for code in ["", wrong, "abc"] {
        let mut fields = ACME.to_vec();
        fields.push(("code", code));
        let refused = owner.create(&fields).await;
        assert_eq!(refused.status().as_u16(), 422, "{code}");
        let text = refused.text();
        assert!(text.contains("value=\"Acme Ltd\""), "{text}");
        assert!(text.contains("id=\"code-error\""), "{text}");
    }
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 0);

    // The code of this half-minute was used to sign in; the next one is accepted early.
    let next = totp::code_at(&owner.site.secret, "alice", now() + 30);
    let mut fields = ACME.to_vec();
    fields.push(("code", next.as_str()));
    let started = owner.create(&fields).await;
    assert_eq!(started.status().as_u16(), 303, "{}", started.text());
    let cookie = started.cookie(COOKIE).expect("the session's new id");
    assert_ne!(cookie, owner.cookie);
    let old = owner.get("/tenants").await;
    assert_eq!(old.status().as_u16(), 404);
    let owner = Owner { cookie, ..owner };
    assert_eq!(owner.ended(&started).await.0, 303);
}

#[laravel::test]
async fn a_failed_create_undoes_itself_and_says_what_to_do() {
    let owner = Owner::new().await;
    std::fs::write(owner.world.base.join("broken"), b"").expect("a file");
    let (status, page) = owner.ended(&owner.create(&ACME).await).await;
    assert_eq!(status, 200);
    assert!(page.contains("Everything was undone"), "{page}");
    assert!(page.contains("value=\"acme.example\""), "{page}");
    assert!(!page.contains(PASSWORD) && !page.contains("db.internal"));
    assert_eq!(owner.stored("acme").await, None);
    assert_eq!(owner.site.count("domains").await, 0);
    assert_eq!(owner.site.audited("tenant.create", "failed").await, 1);
}

#[laravel::test]
async fn a_create_that_stopped_half_way_goes_on_with_the_same_form() {
    let owner = Owner::new().await;
    let broken = owner.world.base.join("broken");
    std::fs::write(&broken, b"").expect("a file");
    // A folder where SQLite keeps its log: the undo cannot remove it.
    let id = TenantId::new("acme").expect("an id");
    let stuck = file(&owner.world.base, &id).with_extension("sqlite-wal");
    std::fs::create_dir_all(&stuck).expect("a folder");

    let (status, page) = owner.ended(&owner.create(&ACME).await).await;
    assert_eq!(status, 200);
    assert!(page.contains("Still there: database tenant_acme"), "{page}");
    assert!(page.contains("it continues where it stopped"), "{page}");
    assert!(!page.contains(PASSWORD), "{page}");
    let stored = owner.stored("acme").await.expect("the row stays");
    assert!(stored.2, "still provisioning, as after tenant:create");
    let tenant = owner.page("/tenants/acme").await;
    assert!(tenant.contains("did not finish"), "{tenant}");

    // Another domain would not continue this create.
    let other = [("id", "acme"), ("domain", "other.example")];
    assert_eq!(owner.create(&other).await.status().as_u16(), 422);

    std::fs::remove_file(&broken).expect("removes");
    std::fs::remove_dir(&stuck).expect("removes");
    let key = key_in(&page);
    let mut form = vec![("request", key.as_str())];
    form.extend_from_slice(&ACME);
    let again = owner.post("/tenants/new", &form).await;
    assert_eq!(owner.ended(&again).await.0, 303);
    assert!(!owner.stored("acme").await.expect("the row").2);
}

#[laravel::test]
async fn a_hostile_name_is_text_everywhere() {
    let owner = Owner::new().await;
    let hostile = "<script>alert(1)</script>\"'&";
    let fields = [
        ("id", "acme"),
        ("name", hostile),
        ("domain", "acme.example"),
    ];
    let started = owner.create(&fields).await;
    assert_eq!(owner.ended(&started).await.0, 303);
    for path in ["/tenants", "/tenants/acme", "/audit", "/jobs"] {
        let text = owner.page(path).await;
        assert!(!text.contains("<script>alert"), "{path}: {text}");
    }
    let row = owner
        .site
        .app
        .scope(async || registry::find(&central(), "acme").await.expect("reads"))
        .await;
    assert_eq!(row.expect("the tenant").name.as_deref(), Some(hostile));
}
