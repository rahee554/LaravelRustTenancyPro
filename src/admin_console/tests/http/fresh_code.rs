//! The five tries of a one-time code on the form that creates a tenant.

use laravel::db::col;

use super::owner::{ACME, Owner};
use crate::admin_console::auth::totp;
use crate::admin_console::now;
use crate::admin_console::tests::central;

/// Different codes, none of them right now or soon.
fn wrong(owner: &Owner, how_many: usize) -> Vec<String> {
    let near =
        [-30, 0, 30, 60, 90].map(|by| totp::code_at(&owner.site.secret, "alice", now() + by));
    (0..)
        .map(|n| format!("{n:06}"))
        .filter(|code| !near.contains(code))
        .take(how_many)
        .collect()
}

/// How often a code was looked at and found wrong.
async fn looked_at(owner: &Owner) -> u64 {
    owner
        .site
        .app
        .scope(async || {
            central()
                .table("tenancy_admin_audit")
                .filter(col("action").eq("request.refused"))
                .filter(col("detail").eq("code"))
                .count()
                .await
                .expect("counts")
        })
        .await
}

#[laravel::test]
async fn codes_sent_at_once_get_five_tries_and_end_the_session() {
    let mut owner = Owner::new().await;
    owner.age_the_code().await;
    let key = owner.key().await;
    let codes = wrong(&owner, 20);
    let forms: Vec<Vec<(&str, &str)>> = codes
        .iter()
        .map(|code| {
            let mut form = vec![("request", key.as_str()), ("code", code.as_str())];
            form.extend_from_slice(&ACME);
            form
        })
        .collect();
    let sent = forms.iter().map(|form| owner.post("/tenants/new", form));
    for response in futures_util::future::join_all(sent).await {
        // Refused, or the session was gone by then.
        let status = response.status().as_u16();
        assert!([404, 422].contains(&status), "{status}");
    }
    assert_eq!(looked_at(&owner).await, 5);
    assert_eq!(owner.site.count("tenancy_admin_sessions").await, 0);
    assert_eq!(owner.site.count("tenancy_admin_jobs").await, 0);
    assert_eq!(owner.get("/tenants").await.status().as_u16(), 404);
}

#[laravel::test]
async fn the_right_code_works_as_the_fifth_try() {
    let mut owner = Owner::new().await;
    owner.age_the_code().await;
    for code in wrong(&owner, 4) {
        let mut fields = ACME.to_vec();
        fields.push(("code", code.as_str()));
        assert_eq!(owner.create(&fields).await.status().as_u16(), 422);
    }
    // The code of this half-minute was used to sign in; the next one is accepted early.
    let next = totp::code_at(&owner.site.secret, "alice", now() + 30);
    let mut fields = ACME.to_vec();
    fields.push(("code", next.as_str()));
    let started = owner.create(&fields).await;
    assert_eq!(started.status().as_u16(), 303, "{}", started.text());
}

#[laravel::test]
async fn five_wrong_codes_one_after_another_sign_out() {
    let mut owner = Owner::new().await;
    owner.age_the_code().await;
    let codes = wrong(&owner, 5);
    for (n, code) in codes.iter().enumerate() {
        let mut fields = ACME.to_vec();
        fields.push(("code", code.as_str()));
        let text = owner.create(&fields).await.text();
        assert_eq!(text.contains("you are signed out"), n == 4, "{n}: {text}");
    }
    assert_eq!(owner.site.count("tenancy_admin_sessions").await, 0);
}
