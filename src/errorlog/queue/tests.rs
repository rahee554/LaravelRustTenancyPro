//! Tests of `queue.rs`.

use std::future::{pending, ready};

use super::super::entry::ErrorKind;
use super::*;

const LONG: Duration = Duration::from_secs(60);

fn filled(places: &[&str]) -> ErrorLog {
    let log = ErrorLog::default();
    for place in places {
        log.push(event("acme", place));
    }
    log
}

#[laravel::test]
async fn a_storm_while_writing_leaves_at_most_one_waiting_writer() {
    let log = filled(&["r0"]);
    let storm = log.clone();
    let (mut written, mut waiters) = (0, 0);
    log.drain_with(LONG, |_| {
        written += 1;
        if written <= 20 {
            storm.push(event("acme", &format!("r{written}")));
            storm.kick_with(|_| {
                waiters += 1;
                true
            });
        }
        ready(Ok(()))
    })
    .await;
    assert_eq!((written, waiters), (21, 1));
}

#[laravel::test]
async fn one_failed_write_loses_only_its_own_entry() {
    let log = filled(&["bad", "one", "two"]);
    let mut written = Vec::new();
    log.drain_with(LONG, |next| {
        ready(if next.event.place == "bad" {
            Err(laravel::Error::msg("failed"))
        } else {
            written.push(next.event.place);
            Ok(())
        })
    })
    .await;
    assert_eq!(written, ["one", "two"]);
    assert_eq!(log.dropped(), 1);
}

#[laravel::test]
async fn three_failures_in_a_row_or_a_timeout_empty_the_queue() {
    let log = filled(&["a", "b", "c", "d", "e"]);
    let mut tried = 0;
    log.drain_with(LONG, |_| {
        tried += 1;
        ready(Err(laravel::Error::msg("failed")))
    })
    .await;
    assert_eq!((tried, log.dropped()), (3, 5));

    let log = filled(&["a", "b", "c"]);
    let mut tried = 0;
    log.drain_with(Duration::from_millis(10), |_| {
        tried += 1;
        pending::<laravel::Result<()>>()
    })
    .await;
    assert_eq!((tried, log.dropped()), (1, 3));
}

#[laravel::test]
async fn a_refused_or_cancelled_writer_counts_what_is_lost() {
    let log = filled(&["a", "b", "c"]);
    log.kick_with(|_| false);
    assert_eq!((log.dropped(), log.waiting().len()), (3, 0));

    let log = filled(&["a", "b", "c"]);
    let writer = log.drain_with(LONG, |_| pending::<laravel::Result<()>>());
    let cut = laravel::task::timeout(Duration::from_millis(20), writer).await;
    assert!(cut.is_err());
    assert_eq!((log.dropped(), log.waiting().len()), (3, 0));
}

#[laravel::test]
async fn a_failed_expiry_stays_due() {
    let log = ErrorLog::default();
    let now = 10 * EXPIRE_EVERY;
    log.expire_with(now, ready(Err(laravel::Error::msg("failed"))))
        .await;
    assert_eq!(log.0.expired_at.load(Ordering::Relaxed), 0);
    log.expire_with(now, ready(Ok(()))).await;
    assert_eq!(log.0.expired_at.load(Ordering::Relaxed), now);
}

fn event(tenant: &str, place: &str) -> Event {
    Event::new(ErrorKind::Request, Some(tenant), place, "E", "failed", 1)
}

#[test]
fn a_noisy_tenant_cannot_push_out_another() {
    let log = ErrorLog::default();
    for n in 0..1_000 {
        log.push(event("noisy", &format!("r{n}")));
    }
    log.push(event("quiet", "r"));
    let waiting = log.waiting();
    assert_eq!(waiting.len(), PER_TENANT + 1);
    assert!(waiting.iter().any(|p| p.event.tenant == "quiet"));
    drop(waiting);
    assert_eq!(log.dropped(), 1_000 - PER_TENANT as u64);
}

#[test]
fn the_queue_is_bounded_and_equal_errors_are_one_entry() {
    let log = ErrorLog::default();
    for n in 0..1_000 {
        log.push(event(&format!("t{n}"), "r"));
        log.push(event("t0", "r"));
    }
    assert_eq!(log.waiting().len(), CAPACITY);
    assert_eq!(log.waiting().front().map(|p| p.hits), Some(1_001));
}
