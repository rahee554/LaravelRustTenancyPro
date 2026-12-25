//! The central table on SQLite: used once, ended once, and the whole redeem over every input.

use std::sync::Arc;

use super::support::{Scratch, central};
use super::{VERIFIER, token};
use crate::backend::BoxFuture;
use crate::impersonation::{Purpose, RedeemRequest, Refusal};
use crate::pool::tests::tenant;
use crate::tenant::{TenantId, TenantStatus};
use crate::tenant_auth::service::{FindUser, GUARD};
use crate::tenant_auth::{SignIns, store};

fn id(tenant: &str) -> TenantId {
    TenantId::new(tenant).unwrap()
}

fn selector(n: usize) -> String {
    format!("{n:024}")
}

#[laravel::test]
async fn a_token_is_used_once_and_an_impersonation_ends_once() {
    let scratch = Scratch::new();
    let app = scratch.app().await;
    app.scope(async || {
        let conn = central();
        let row = token(&selector(1), "acme", Purpose::Impersonation);
        store::insert(&conn, &row, 900).await.unwrap();
        let stored = store::find(&conn, &row.selector).await.unwrap().unwrap();
        assert_eq!(stored.token.tenant_identity.as_deref(), Some("tenant_acme"));
        assert_eq!((stored.session_ends_at, stored.ended_at), (None, None));

        // An unused one cannot be ended, and at its last second it is over.
        assert!(
            !store::end(&conn, &row.selector, &id("acme"), "x", 950)
                .await
                .unwrap()
        );
        assert!(
            !store::mark_used(&conn, &row, 1_000, Some(4_000))
                .await
                .unwrap()
        );
        // The update itself is bound to the tenant, the user and the purpose.
        for wrong in 0..3 {
            let mut other = row.clone();
            match wrong {
                0 => other.tenant_id = "globex".to_owned(),
                1 => other.user_id = "2".to_owned(),
                _ => other.purpose = Purpose::Handoff.as_str().to_owned(),
            }
            let used = store::mark_used(&conn, &other, 950, None).await.unwrap();
            assert!(!used, "{wrong}");
        }
        assert!(
            store::mark_used(&conn, &row, 950, Some(4_000))
                .await
                .unwrap()
        );
        assert!(
            !store::mark_used(&conn, &row, 950, Some(9_000))
                .await
                .unwrap()
        );

        // Running in its own tenant until its end; another tenant neither sees nor ends it.
        for (tenant, now, running) in [("acme", 3_999, 1), ("acme", 4_000, 0), ("globex", 960, 0)] {
            let rows = store::live(&conn, &id(tenant), now).await.unwrap();
            assert_eq!(rows.len(), running, "{tenant} {now}");
        }
        assert!(
            !store::end(&conn, &row.selector, &id("globex"), "x", 960)
                .await
                .unwrap()
        );
        assert!(
            store::end(&conn, &row.selector, &id("acme"), "left", 960)
                .await
                .unwrap()
        );
        assert!(
            !store::end(&conn, &row.selector, &id("acme"), "again", 970)
                .await
                .unwrap()
        );
        assert!(
            store::live(&conn, &id("acme"), 970)
                .await
                .unwrap()
                .is_empty()
        );

        // Much later an unused token is cleaned up; the used one is the record and stays.
        let unused = token(&selector(2), "acme", Purpose::Handoff);
        store::insert(&conn, &unused, 900).await.unwrap();
        let mut late = token(&selector(3), "acme", Purpose::Handoff);
        late.expires_at = 9_000_000;
        store::insert(&conn, &late, 8_000_000).await.unwrap();
        assert!(
            store::find(&conn, &unused.selector)
                .await
                .unwrap()
                .is_none()
        );
        let kept = store::find(&conn, &row.selector).await.unwrap().unwrap();
        assert_eq!(kept.ended_at, Some(960));
    })
    .await;
}

/// Token tenant x host tenant x status x time x used x token purpose x route purpose, through the
/// real redeem and the real table. A refused try leaves the token as it was; a good one works once.
#[laravel::test]
async fn every_combination_redeems_as_decided_and_only_once() {
    let scratch = Scratch::new();
    let app = scratch.app().await;
    app.scope(async || {
        let conn = central();
        let hash = laravel::hash::make(VERIFIER).await.unwrap().into_string();
        let sign_ins = laravel::resolve::<SignIns>().await.unwrap();
        let find: FindUser<String> = Arc::new(
            |id: String| -> BoxFuture<'static, laravel::Result<Option<String>>> {
                Box::pin(async move { Ok(Some(id)) })
            },
        );
        let purposes = [Purpose::Impersonation, Purpose::Handoff];
        let statuses = [
            TenantStatus::Active,
            TenantStatus::Inactive,
            TenantStatus::Suspended,
            TenantStatus::Blocked,
        ];
        let (mut n, mut good) = (0, 0);
        for token_tenant in ["acme", "globex"] {
            for host in ["acme", "globex"] {
                for status in statuses {
                    for now in [999, 1_000, 1_001] {
                        for used in [false, true] {
                            for purpose in purposes {
                                for route in purposes {
                                    n += 1;
                                    let mut row = token(&selector(n), token_tenant, purpose);
                                    row.verifier_hash.clone_from(&hash);
                                    store::insert(&conn, &row, 900).await.unwrap();
                                    if used {
                                        store::mark_used(&conn, &row, 500, None).await.unwrap();
                                    }
                                    let mut on = tenant(host);
                                    on.status = status;
                                    let request = RedeemRequest {
                                        on_central_domain: false,
                                        tenant: Some(&on),
                                        tenant_identity: Some(on.database.name.as_str()),
                                        guard: GUARD,
                                        purpose: route,
                                        now,
                                    };
                                    let presented = format!("{}.{VERIFIER}", row.selector);
                                    let case = format!(
                                        "{token_tenant} on {host} {status:?} {now} used {used} \
                                         {purpose:?} at {route:?}"
                                    );
                                    let right = token_tenant == host
                                        && status == TenantStatus::Active
                                        && now < 1_000
                                        && !used
                                        && purpose == route;
                                    let first = sign_ins.redeem(&request, &presented, &find).await;
                                    let first = first.unwrap();
                                    assert_eq!(first.is_ok(), right, "{case}");
                                    let stored = store::find(&conn, &row.selector).await.unwrap();
                                    let consumed = stored.unwrap().token.consumed_at;
                                    let expected = if right {
                                        Some(now)
                                    } else {
                                        used.then_some(500)
                                    };
                                    assert_eq!(consumed, expected, "{case}");
                                    if let Ok(first) = first {
                                        good += 1;
                                        assert_eq!(first.user, "1");
                                        let shown =
                                            first.impersonation.map(|i| (i.actor, i.tenant));
                                        let acts = ("support:7".to_owned(), host.to_owned());
                                        let expected =
                                            (route == Purpose::Impersonation).then_some(acts);
                                        assert_eq!(shown, expected, "{case}");
                                        let again =
                                            sign_ins.redeem(&request, &presented, &find).await;
                                        let again = again.unwrap().err();
                                        assert_eq!(again, Some(Refusal::Used), "{case}");
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!((n, good), (2 * 2 * 4 * 3 * 2 * 2 * 2, 4));
    })
    .await;
}

/// Of requests sent at the same moment with one token, exactly one gets in.
#[laravel::test]
async fn a_race_for_one_token_has_one_winner() {
    let scratch = Scratch::new();
    let app = scratch.app().await;
    app.scope(async || {
        let conn = central();
        let row = token(&selector(1), "acme", Purpose::Handoff);
        store::insert(&conn, &row, 900).await.unwrap();
        let (a, b, c) = futures_util::future::join3(
            store::mark_used(&conn, &row, 950, None),
            store::mark_used(&conn, &row, 950, None),
            store::mark_used(&conn, &row, 950, None),
        )
        .await;
        // A loser is told "used", or its database call fails: never a second yes.
        let yes = [a, b, c].into_iter().filter_map(Result::ok);
        assert_eq!(yes.filter(|yes| *yes).count(), 1);
    })
    .await;
}
