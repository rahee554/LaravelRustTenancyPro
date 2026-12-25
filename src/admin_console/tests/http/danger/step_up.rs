//! The code of the dangerous actions: five tries, and a new session id for the right one.

use super::{ON, Owner, hidden, key_in};
use crate::admin_console::auth::totp;
use crate::admin_console::now;
use crate::admin_console::tests::http::{BASE, COOKIE};
use crate::admin_console::tests::world::CENTRAL_BEHIND;

const PAGE: &str = "/migrations/central";

async fn ready() -> (Owner, String) {
    let mut owner = Owner::with(&ON, &[CENTRAL_BEHIND]).await;
    owner.age_the_code().await;
    let page = owner.page(PAGE).await;
    (owner, page)
}

impl Owner {
    async fn with_code(
        &self,
        page: &str,
        seen: &str,
        code: &str,
    ) -> laravel::testing::TestResponse {
        let key = key_in(page);
        let fields = [
            ("request", key.as_str()),
            ("seen", seen),
            ("confirm", "central"),
            ("code", code),
        ];
        self.post(PAGE, &fields).await
    }
}

#[laravel::test]
async fn five_wrong_codes_end_the_session() {
    let (owner, page) = ready().await;
    let (seen, wrong) = (hidden(&page, "seen"), owner.site.wrong_code());
    for n in 1..=5 {
        let refused = owner.with_code(&page, &seen, wrong).await;
        assert_eq!(refused.status().as_u16(), 422, "{n}");
        let ended = refused.text().contains("you are signed out");
        assert_eq!(ended, n == 5, "{n}: {}", refused.text());
    }
    assert_eq!(owner.site.count("tenancy_admin_sessions").await, 0);
    assert_eq!(owner.get("/tenants").await.status().as_u16(), 404);
    owner.nothing_started("migrate-central").await;
}

#[laravel::test]
async fn the_right_code_does_it_and_changes_the_session_id() {
    let (mut owner, page) = ready().await;
    let seen = hidden(&page, "seen");
    // The code of this half-minute was used to sign in; the next one is accepted early.
    let next = totp::code_at(&owner.site.secret, "alice", now() + 30);
    let started = owner.with_code(&page, &seen, &next).await;
    let id = started.cookie(COOKIE).expect("a new session id");
    assert_ne!(id, owner.cookie);
    assert_eq!(owner.get("/tenants").await.status().as_u16(), 404);
    owner.cookie = id;
    let ended = owner.finished(&started).await;
    assert!(ended.contains("Migrations run: 2."), "{ended}");
}

/// The answer that nothing was done carries the new id too, or the operator would be signed out.
#[laravel::test]
async fn a_changed_state_after_the_right_code_keeps_the_operator_signed_in() {
    let (mut owner, page) = ready().await;
    let next = totp::code_at(&owner.site.secret, "alice", now() + 30);
    let answer = owner.with_code(&page, "another state", &next).await;
    owner.cookie = answer.cookie(COOKIE).expect("a new session id");
    super::assert_changed(&owner, &answer).await;
    let url = format!("{BASE}/tenants");
    let page = owner.site.get(&url, Some(&owner.cookie)).await;
    assert_eq!(page.status().as_u16(), 200);
    owner.nothing_started("migrate-central").await;
}
