//! Each of the four actions needs the owner's role, the switch, the exact target, a fresh code, the
//! session's token and the console's origin. Every case changes one thing of a request that would
//! have worked.

use laravel::testing::MakesHttpRequests as _;

use super::{DAY, ON, Owner, hidden, key_in};
use crate::admin_console::role::AdminRole;
use crate::admin_console::tests::http::{BASE, COOKIE, ORIGIN, ViaProxy as _};
use crate::admin_console::tests::world::CENTRAL_BEHIND;

struct Action {
    page: String,
    to: &'static str,
    word: &'static str,
}

/// `acme` has a backup, `beta` is due, and central migrations wait.
async fn ready() -> (Owner, Vec<Action>) {
    let owner = Owner::with(&ON, &[CENTRAL_BEHIND]).await;
    owner.add_tenant("acme").await;
    owner.add_tenant("beta").await;
    owner.due_in("beta", -DAY).await;
    let file = owner.back_up("acme").await;
    let restore = format!("/tenants/acme/restore?file={file}");
    let actions = [
        (restore.as_str(), "/tenants/acme/restore", "acme"),
        ("/tenants/acme/deletion", "/tenants/acme/deletion", "acme"),
        ("/deletions/purge", "/deletions/purge", "purge"),
        ("/migrations/central", "/migrations/central", "central"),
    ];
    let actions = actions.map(|(page, to, word)| Action {
        page: page.to_owned(),
        to,
        word,
    });
    (owner, actions.into())
}

async fn untouched(owner: &Owner) {
    for kind in ["restore", "purge", "migrate-central"] {
        owner.nothing_started(kind).await;
    }
    // Only the one made by the test.
    assert_eq!(owner.site.count("tenant_deletions").await, 1);
    assert_eq!(owner.site.count("tenancy_admin_deletions").await, 0);
}

#[laravel::test]
async fn only_an_owner_sees_the_pages_and_may_act() {
    let (owner, actions) = ready().await;
    for role in [AdminRole::Operator, AdminRole::Viewer] {
        for action in &actions {
            owner.become_role(AdminRole::Owner).await;
            let page = owner.page(&action.page).await;
            owner.become_role(role).await;
            assert_eq!(owner.get(&action.page).await.status().as_u16(), 403);
            let refused = owner.send(&page, action.to, action.word).await;
            assert_eq!(refused.status().as_u16(), 403, "{}", action.to);
        }
    }
    untouched(&owner).await;
}

#[laravel::test]
async fn the_exact_target_must_be_typed() {
    let (owner, actions) = ready().await;
    for action in &actions {
        let page = owner.page(&action.page).await;
        for typed in [
            "",
            "yes",
            &action.word.to_uppercase(),
            "acme2",
            &format!(" {} ", action.word),
        ] {
            let refused = owner.send(&page, action.to, typed).await;
            assert_eq!(refused.status().as_u16(), 422, "{} {typed}", action.to);
            assert!(refused.text().contains("does not match"));
        }
    }
    untouched(&owner).await;
}

#[laravel::test]
async fn an_old_code_is_asked_for_again() {
    let (mut owner, actions) = ready().await;
    owner.age_the_code().await;
    for action in &actions {
        let page = owner.page(&action.page).await;
        assert!(page.contains("name=\"code\""), "{page}");
        let refused = owner.send(&page, action.to, action.word).await;
        assert_eq!(refused.status().as_u16(), 422, "{}", action.to);
        assert!(refused.text().contains("Enter the 6-digit code."));
    }
    untouched(&owner).await;
    // An empty field costs no try, so the session is still there.
    assert_eq!(owner.site.count("tenancy_admin_sessions").await, 1);
}

#[laravel::test]
async fn the_token_and_the_origin_are_checked() {
    let (owner, actions) = ready().await;
    for action in &actions {
        let page = owner.page(&action.page).await;
        let (key, seen) = (key_in(&page), hidden(&page, "seen"));
        for (origin, token) in [
            (Some(ORIGIN), "wrong"),
            (Some("https://evil.test"), owner.token.as_str()),
            (None, owner.token.as_str()),
        ] {
            let url = format!("{BASE}{}", action.to);
            let mut request = owner.site.app.post(url).via_proxy();
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            let form = [
                ("csrf", token),
                ("request", key.as_str()),
                ("seen", seen.as_str()),
                ("confirm", action.word),
            ];
            let refused = request.form(form).cookie(COOKIE, &owner.cookie).await;
            assert_eq!(refused.status().as_u16(), 403, "{}", action.to);
        }
    }
    untouched(&owner).await;
}

#[laravel::test]
async fn with_the_switch_off_no_page_offers_it_and_no_request_does_it() {
    let owner = Owner::with(&[], &[CENTRAL_BEHIND]).await;
    owner.add_tenant("acme").await;
    owner.add_tenant("beta").await;
    owner.due_in("beta", -DAY).await;
    let file = owner.back_up("acme").await;
    let list = owner.page("/tenants/acme/backups").await;
    assert!(!list.contains("/restore?"), "{list}");
    let restore = format!("/tenants/acme/restore?file={file}");
    for (page, to, word) in [
        (restore.as_str(), "/tenants/acme/restore", "acme"),
        ("/tenants/acme/deletion", "/tenants/acme/deletion", "acme"),
        ("/deletions/purge", "/deletions/purge", "purge"),
        ("/migrations/central", "/migrations/central", "central"),
    ] {
        let shown = owner.page(page).await;
        assert!(shown.contains("TENANCY_PRO_ADMIN_DANGEROUS"), "{shown}");
        assert!(!shown.contains("name=\"confirm\""), "{shown}");
        let refused = owner.post(to, &[("confirm", word)]).await;
        assert_eq!(refused.status().as_u16(), 422, "{to}");
        let words = refused.text();
        assert!(words.contains("TENANCY_PRO_ADMIN_DANGEROUS"), "{words}");
    }
    untouched(&owner).await;
}
