//! Every order of lock operations by two owners in two tenants and outside both, against a small
//! model of what must happen.

use super::*;

const PLACES: [Option<&str>; 3] = [Some("a"), Some("b"), None];
const OWNERS: [&str; 2] = ["owner-1", "owner-2"];
const STEPS: u32 = 4;
const TTL: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug)]
enum Op {
    Acquire,
    Release,
    Refresh,
}

/// Which tenant's lock each owner holds.
#[derive(Default)]
struct Model([Option<&'static str>; 2]);

impl Model {
    /// What the store must answer; `None` is a refusal.
    fn step(&mut self, op: Op, owner: usize, place: Option<&'static str>) -> Option<bool> {
        match (op, self.0[owner]) {
            (Op::Acquire, Some(_)) => Some(false),
            (Op::Acquire, None) => {
                let place = place?;
                let free = !self.0.contains(&Some(place));
                if free {
                    self.0[owner] = Some(place);
                }
                Some(free)
            }
            (Op::Release, held) => {
                self.0[owner] = None;
                Some(held.is_some())
            }
            (Op::Refresh, held) => Some(held.is_some()),
        }
    }
}

#[laravel::test]
async fn a_lock_stays_in_the_tenant_that_took_it_in_every_order() {
    let mut steps = Vec::new();
    for op in [Op::Acquire, Op::Release, Op::Refresh] {
        for owner in 0..OWNERS.len() {
            for place in PLACES {
                steps.push((op, owner, place));
            }
        }
    }
    app("memory")
        .scope(async || {
            for order in 0..steps.len().pow(STEPS) {
                let (store, mut model, mut rest) = (bare(), Model::default(), order);
                let mut done = Vec::new();
                for _ in 0..STEPS {
                    let (op, owner, place) = steps[rest % steps.len()];
                    rest /= steps.len();
                    done.push((op, owner, place));
                    let name = OWNERS[owner];
                    let answer = at(place, async {
                        match op {
                            Op::Acquire => store.acquire_lock("app_job", name, TTL).await,
                            Op::Release => store.release_lock("app_job", name).await,
                            Op::Refresh => store.refresh_lock("app_job", name, TTL).await,
                        }
                    })
                    .await;
                    assert_eq!(answer.ok(), model.step(op, owner, place), "{done:?}");
                }
                for tenant in ["a", "b"] {
                    let holder = at(Some(tenant), store.lock_owner("app_job")).await.unwrap();
                    let expected = model.0.iter().position(|held| *held == Some(tenant));
                    assert_eq!(holder.as_deref(), expected.map(|o| OWNERS[o]), "{done:?}");
                }
            }
        })
        .await;
}

/// The process stopped after it took the lock and before it wrote where. Only the tenant itself
/// can still release the lock; everybody else finds nothing.
#[laravel::test]
async fn a_lock_without_a_record_is_only_released_from_its_own_tenant() {
    app("memory")
        .scope(async || {
            let store = bare();
            let taken = at(Some("a"), store.acquire_lock("app_job", "o", TTL)).await;
            assert!(taken.unwrap());
            let record = store.keys.owner("job", "o");
            on!(store, inner => inner.force_release_lock(&record)).unwrap();
            for place in [None, Some("b")] {
                let released = at(place, store.release_lock("app_job", "o")).await;
                assert!(!released.unwrap(), "{place:?}");
            }
            let released = at(Some("a"), store.release_lock("app_job", "o")).await;
            assert!(released.unwrap());
        })
        .await;
}

/// Every order of three writes and clears by two tenants and central code.
#[laravel::test]
async fn a_clear_empties_exactly_the_callers_own_space_in_every_order() {
    const WHO: [Option<&str>; 3] = [Some("a"), Some("b"), None];
    app("memory")
        .scope(async || {
            for order in 0..6_usize.pow(5) {
                let (store, mut rest) = (bare(), order);
                let mut expected = [None, None, None];
                for step in 0..5 {
                    let (who, clears) = (rest % 3, rest / 3 % 2 == 1);
                    rest /= 6;
                    let work = async {
                        if clears {
                            return store.flush().await;
                        }
                        store.put("app_k", format!("{step}"), TTL).await
                    };
                    let central = WHO[who].is_none();
                    let result = match central {
                        false => at(WHO[who], work).await,
                        // `flush` has to be allowed here like any other call.
                        true => at(None, in_central_cache(work)).await,
                    };
                    result.unwrap();
                    expected[who] = (!clears).then(|| step.to_string());
                }
                for (who, expected) in WHO.into_iter().zip(expected) {
                    let found = at(who, in_central_cache(store.get("app_k"))).await;
                    assert_eq!(found.unwrap(), expected, "order {order}, {who:?}");
                }
            }
        })
        .await;
}
