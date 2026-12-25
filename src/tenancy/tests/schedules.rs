//! Two tenants on one thread, in every order in which an executor can poll them.
//!
//! Each side looks at its marker and its connection [`POLLS`] times and gives the thread back after
//! each look. There are 70 orders of four polls of one side and four of the other, and every pair of
//! the three ways to be in a tenant is run through all of them. Between two polls the caller looks
//! too: it must be in no tenant.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

use laravel::stream::StreamExt as _;

use super::*;
use crate::run_each::fixtures::Fixture;

const POLLS: u32 = 4;

type Side = Pin<Box<dyn Future<Output = ()>>>;

#[derive(Clone, Copy, Debug)]
enum Kind {
    Within,
    Held,
    Streamed,
}

/// Gives the thread back once.
async fn give_way() {
    let mut waited = false;
    poll_fn(|_| {
        if std::mem::replace(&mut waited, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

async fn look(tenant: &'static str) {
    for _ in 0..POLLS {
        assert_eq!(seen(), in_tenant(tenant));
        assert_eq!(current_tenant(), Ok(id(tenant)));
        give_way().await;
    }
}

/// Work in `tenant` that is not polled yet.
async fn side(kind: Kind, tenant: &'static str) -> Side {
    match kind {
        Kind::Within => Box::pin(async move {
            within_tenant(&id(tenant), |_| look(tenant)).await.unwrap();
        }),
        // Made in the tenant, polled after the tenant's own work has ended.
        Kind::Held => {
            let held = within_tenant(&id(tenant), |_| async { hold() }).await;
            Box::pin(held.unwrap().unwrap().run(look(tenant)))
        }
        Kind::Streamed => {
            let looks = laravel::stream::stream! {
                for _ in 0..POLLS {
                    yield seen();
                    give_way().await;
                }
            };
            let looks = within_tenant(&id(tenant), |_| async { stream(looks) }).await;
            let mut looks = looks.unwrap().unwrap();
            Box::pin(async move {
                let mut count = 0;
                while let Some(found) = looks.next().await {
                    assert_eq!(found, in_tenant(tenant));
                    assert_eq!(seen(), central(), "the reader is in no tenant");
                    count += 1;
                }
                assert_eq!(count, POLLS);
            })
        }
    }
}

/// Polls the sides in the order of the bits of `order`, then in turn until both are done.
async fn run(mut sides: [Side; 2], order: u32) {
    let mut done = [false; 2];
    let mut step = 0;
    poll_fn(|cx| {
        for _ in 0..2 * POLLS {
            let turn = if step < 2 * POLLS {
                order >> step
            } else {
                step
            };
            let which = (turn % 2) as usize;
            step += 1;
            if !done[which] {
                done[which] = sides[which].as_mut().poll(cx).is_ready();
            }
            assert_eq!(seen(), central(), "between two polls");
        }
        if done == [true, true] {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

#[laravel::test]
async fn two_tenants_on_one_thread_never_see_each_other_in_any_order() {
    let fixture = Fixture::new(&["a", "b"], 2);
    let runtime = fixture.runtime.clone();
    fixture
        .application(|app| {
            app.instance(runtime);
        })
        .scope(async || {
            let kinds = [Kind::Within, Kind::Held, Kind::Streamed];
            let orders: Vec<u32> = (0..1_u32 << (2 * POLLS))
                .filter(|order| order.count_ones() == POLLS)
                .collect();
            assert_eq!(orders.len(), 70);
            for first in kinds {
                for second in kinds {
                    for order in &orders {
                        run([side(first, "a").await, side(second, "b").await], *order).await;
                    }
                }
            }
            assert_eq!(fixture.pools.stats().leases, 0);
        })
        .await;
}
