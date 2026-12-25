//! Giving up a tenant whose creation stopped, where `tenant:drop` does not know it.

use super::COOKIE;
use super::owner::{ACME, Owner};
use crate::admin_console::auth::totp;
use crate::admin_console::now;
use crate::admin_console::tests::sqlite_tenants::{port, wanted};
use crate::admin_console::tests::world_create::file;
use crate::tenant::TenantId;

const PATH: &str = "/tenants/acme/abandon";
const TYPED: [(&str, &str); 1] = [("abandon", "acme")];

/// The create of `acme` stopped after it made the database file.
async fn stopped() -> Owner {
    let owner = Owner::new().await;
    owner
        .site
        .app
        .scope(async || {
            let port = port().await;
            let new = wanted("acme");
            port.admin().reserve(&new).await.expect("reserves");
            port.admin().create_database(&new).await.expect("creates");
        })
        .await;
    owner
}

#[laravel::test]
async fn an_owner_gives_up_an_unfinished_tenant_and_its_file_stays() {
    let owner = stopped().await;
    let page = owner.page("/tenants/acme").await;
    assert!(page.contains("Give up this tenant"), "{page}");
    for typed in ["", "ACME", "globex"] {
        let refused = owner.post(PATH, &[("abandon", typed)]).await;
        assert_eq!(refused.status().as_u16(), 422, "{typed}");
        assert!(refused.text().contains("id=\"abandon-error\""), "{typed}");
    }
    assert!(owner.stored("acme").await.is_some());

    let done = owner.post(PATH, &TYPED).await;
    assert_eq!(done.status().as_u16(), 200, "{}", done.text());
    let text = done.text();
    assert!(text.contains("tenant_acme.sqlite"), "{text}");
    let base = owner.world.base.to_string_lossy().into_owned();
    assert!(!text.contains(&base), "a file name, not a path: {text}");
    assert_eq!(owner.stored("acme").await, None);
    assert_eq!(owner.site.count("domains").await, 0);
    let id = TenantId::new("acme").expect("an id");
    let kept = file(&owner.world.base, &id);
    assert!(kept.is_file());
    for outcome in ["started", "done"] {
        let rows = owner.site.audited("tenant.create.abandon", outcome).await;
        assert_eq!(rows, 1, "{outcome}");
    }

    // The next tenant of this id gets neither the file nor its place.
    std::fs::write(&kept, b"earlier").expect("writes");
    let (status, page) = owner.ended(&owner.create(&ACME).await).await;
    assert_eq!(status, 200);
    assert!(
        page.contains("It failed while making its database"),
        "{page}"
    );
    assert_eq!(std::fs::read(&kept).expect("reads"), b"earlier");
    assert_eq!(owner.stored("acme").await, None);
}

#[laravel::test]
async fn giving_up_needs_a_fresh_code() {
    let mut owner = stopped().await;
    owner.age_the_code().await;
    for code in ["", owner.site.wrong_code()] {
        let refused = owner.post(PATH, &[TYPED[0], ("code", code)]).await;
        assert_eq!(refused.status().as_u16(), 422, "{code}");
        assert!(refused.text().contains("id=\"code-error\""), "{code}");
    }
    assert!(owner.stored("acme").await.is_some());
    let next = totp::code_at(&owner.site.secret, "alice", now() + 30);
    let done = owner.post(PATH, &[TYPED[0], ("code", next.as_str())]).await;
    assert_eq!(done.status().as_u16(), 200, "{}", done.text());
    let cookie = done.cookie(COOKIE).expect("the session's new id");
    assert_ne!(cookie, owner.cookie);
    assert_eq!(owner.stored("acme").await, None);
}

#[laravel::test]
async fn a_finished_tenant_is_not_given_up() {
    let owner = Owner::new().await;
    assert_eq!(owner.ended(&owner.create(&ACME).await).await.0, 303);
    let page = owner.page("/tenants/acme").await;
    assert!(!page.contains("Give up this tenant"), "{page}");
    let refused = owner.post(PATH, &TYPED).await;
    assert_eq!(refused.status().as_u16(), 422);
    assert!(owner.stored("acme").await.is_some());
    assert_eq!(
        owner
            .post("/tenants/nobody/abandon", &TYPED)
            .await
            .status()
            .as_u16(),
        404
    );
    assert_eq!(
        owner.site.audited("tenant.create.abandon", "started").await,
        0
    );
}
