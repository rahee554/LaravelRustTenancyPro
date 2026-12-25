//! The pool's rules over the in-memory store: claiming, filling, migrating and clearing.

use std::future::Future;
use std::pin::pin;
use std::task::Poll;

use super::PendingState::{Building, Claimed, Ready, Removing};
use super::claim::claim;
use super::fake::{Fake, db};
use super::*;
use crate::fake_backend::block_on;

const STATES: [PendingState; 4] = [Building, Ready, Claimed, Removing];

fn id(text: &str) -> TenantId {
    TenantId::new(text).unwrap()
}

/// Polls two futures in turn until both are done.
async fn both<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let (mut a, mut b) = (pin!(a), pin!(b));
    let (mut left, mut right) = (None, None);
    std::future::poll_fn(|cx| {
        if left.is_none()
            && let Poll::Ready(out) = a.as_mut().poll(cx)
        {
            left = Some(out);
        }
        if right.is_none()
            && let Poll::Ready(out) = b.as_mut().poll(cx)
        {
            right = Some(out);
        }
        if left.is_some() && right.is_some() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    (left.unwrap(), right.unwrap())
}

#[test]
fn state_texts_round_trip_and_nothing_else_parses() {
    for state in STATES {
        assert_eq!(PendingState::parse(state.as_str()), Some(state));
    }
    for bad in ["", "Ready", "ready ", "done"] {
        assert_eq!(PendingState::parse(bad), None);
    }
}

#[test]
fn two_claims_at_once_never_get_the_same_database() {
    for ready in 0..=2 {
        let fake = Fake::new();
        for n in 0..ready {
            fake.put(&format!("p{n}"), Ready, &["m1"], None);
        }
        let pool = fake.pool();
        let (a, b) = (id("a"), id("b"));
        let (first, second) = block_on(both(claim(&pool, &a), claim(&pool, &b)));
        let names: Vec<_> = [first.unwrap(), second.unwrap()]
            .into_iter()
            .flatten()
            .map(|c| c.name)
            .collect();
        assert_eq!(names.len(), ready.min(2), "{ready} ready");
        if names.len() == 2 {
            assert_ne!(names[0], names[1]);
        }
    }
}

/// Every state, schema age, holder, existence and tenant row: only a free, ready, current, existing
/// database that no tenant names is taken, or the one this id already holds.
#[test]
fn claim_takes_only_what_is_safe_for_every_record() {
    let holders = [None, Some("me"), Some("other")];
    for state in STATES {
        for current in [false, true] {
            for holder in holders {
                for exists in [false, true] {
                    for named in [false, true] {
                        let fake = Fake::new();
                        let schema = if current { "m1" } else { "m0" };
                        fake.put("p", state, &[schema], holder);
                        if !exists {
                            fake.databases.lock().unwrap().clear();
                        }
                        if named {
                            fake.tenants.lock().unwrap().insert("p".into(), false);
                        }
                        let got = block_on(claim(&fake.pool(), &id("me"))).unwrap();
                        let resumed = state == Claimed && holder == Some("me") && exists;
                        let taken =
                            state == Ready && holder.is_none() && current && exists && !named;
                        let case = format!("{state:?} {current} {holder:?} {exists} {named}");
                        assert_eq!(got.is_some(), resumed || taken, "{case}");
                        if let Some(got) = got {
                            assert_eq!(got.fresh, taken, "{case}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_refused_engine_claims_fills_and_clears_nothing() {
    let fake = Fake::new();
    fake.put("p", Ready, &["m1"], None);
    *fake.refusal.lock().unwrap() = Some("not on SQLite".into());
    let pool = fake.pool();
    assert!(block_on(claim(&pool, &id("a"))).unwrap().is_none());
    for err in [
        block_on(fill(&pool, 1)).unwrap_err(),
        block_on(migrate(&pool)).unwrap_err(),
        block_on(clear(&pool)).unwrap_err(),
        block_on(list_lines(&pool)).unwrap_err(),
    ] {
        assert!(err.to_string().contains("SQLite"), "{err}");
    }
    assert!(fake.has_database("p") && fake.row("p").is_some());
}

#[test]
fn fill_tops_up_once_and_migrates_outdated_databases_first() {
    let fake = Fake::new();
    let pool = fake.pool();
    let first = block_on(fill(&pool, 2)).unwrap();
    assert_eq!((first.built.len(), first.ready), (2, 2));
    let again = block_on(fill(&pool, 2)).unwrap();
    assert_eq!((again.built.len(), again.ready), (0, 2));

    *fake.schema.lock().unwrap() = vec!["m1".into(), "m2".into()];
    assert!(
        block_on(claim(&pool, &id("a"))).unwrap().is_none(),
        "out of date is never claimed"
    );
    let report = block_on(fill(&pool, 2)).unwrap();
    assert_eq!((report.migrated.len(), report.built.len()), (2, 0));
    assert!(block_on(claim(&pool, &id("a"))).unwrap().is_some());
}

#[test]
fn a_failed_build_leaves_no_database_without_a_record() {
    for failing in [vec!["create"], vec!["migrate"], vec!["migrate", "drop"]] {
        let fake = Fake::new();
        *fake.failing.lock().unwrap() = failing.clone();
        block_on(fill(&fake.pool(), 1)).unwrap_err();
        let rows = fake.rows.lock().unwrap().len();
        let databases = fake.databases.lock().unwrap().len();
        assert_eq!(rows, databases, "{failing:?}");
        assert_eq!(rows, usize::from(failing.contains(&"drop")), "{failing:?}");
    }
}

/// Every state crossed with no tenant row, an unfinished one and a finished one.
#[test]
fn clear_never_drops_a_database_that_a_tenant_names() {
    for state in STATES {
        for tenant in [None, Some(true), Some(false)] {
            let fake = Fake::new();
            let holder = (state == Claimed).then_some("a");
            fake.put("p", state, &["m1"], holder);
            if let Some(provisioning) = tenant {
                fake.tenants
                    .lock()
                    .unwrap()
                    .insert("p".into(), provisioning);
            }
            block_on(clear(&fake.pool())).unwrap();
            let case = format!("{state:?} {tenant:?}");
            assert_eq!(fake.has_database("p"), tenant.is_some(), "{case}");
            assert_eq!(fake.row("p").is_some(), tenant == Some(true), "{case}");
            if tenant == Some(true) {
                let back = if state == Removing { Ready } else { state };
                assert_eq!(fake.row("p").unwrap().state, back, "{case}");
            }
        }
    }
}

#[test]
fn a_failed_drop_is_retried_by_the_next_clear() {
    let fake = Fake::new();
    fake.put("p", Ready, &["m1"], None);
    fake.failing.lock().unwrap().push("drop");
    let report = block_on(clear(&fake.pool())).unwrap();
    assert_eq!(report.failed.len(), 1);
    assert_eq!(fake.row("p").unwrap().state, Removing);
    fake.failing.lock().unwrap().clear();
    let report = block_on(clear(&fake.pool())).unwrap();
    assert_eq!(report.removed, vec![db("p")]);
    assert!(fake.row("p").is_none() && !fake.has_database("p"));
}

/// `create_tenant_pooled` takes a ready database only for a tenant on no particular host and on the
/// pool's engine.
#[test]
fn a_ready_database_is_taken_only_without_a_host_and_on_the_pool_engine() {
    for host in [None, Some("db-2")] {
        for matches in [true, false] {
            let fake = Fake::new();
            fake.put("p0", Ready, &["m1"], None);
            *fake.other_engine.lock().unwrap() = !matches;
            let pool = fake.pool();
            let admin = Refuses;
            let request = CreateRequest {
                id: "a",
                domain: "a.example.com",
                database: None,
                host: host.map(str::to_owned),
                username: None,
                password: crate::secret::Secret::new(""),
            };
            // The create itself fails at `reserve`, which gives a claim back.
            assert!(block_on(create_tenant_pooled(&admin, Some(&pool), request)).is_err());
            let taken = host.is_none() && matches;
            assert_eq!(*fake.claims.lock().unwrap(), usize::from(taken), "{host:?}");
            assert_eq!(fake.row("p0").unwrap().state, Ready);
        }
    }
}

/// An application with no tenant, whose `reserve` is the trait's refusal.
struct Refuses;

impl crate::ops::admin::TenantAdmin for Refuses {
    fn central_database(&self) -> &str {
        "central"
    }

    fn list(
        &self,
    ) -> BoxFuture<'_, Result<Vec<crate::ops::admin::TenantSummary>, crate::backend::BackendError>>
    {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn find<'a>(
        &'a self,
        _id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<crate::ops::admin::TenantSummary>, crate::backend::BackendError>>
    {
        Box::pin(async { Ok(None) })
    }

    fn drop_tenant<'a>(
        &'a self,
        _id: &'a TenantId,
        _database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, crate::backend::BackendError>> {
        Box::pin(async { Ok(false) })
    }
}
