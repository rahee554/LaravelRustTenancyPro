// Adapted from laravel-rust-tenancy, src/database/postgres.rs (its retry tests). MIT License,
// Copyright (c) 2026 Jonathan MacGregor; see references/laravel-rust-tenancy/LICENSE. Changed: run
// with a no-op waker and an injected no-op wait instead of a Tokio runtime.

//! Tests for the forced-drop retry loop. No server or runtime is needed.

use std::future::{Future, Ready, ready};
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use super::retry::{DROP_BACKOFF, in_use, is_in_use, retry_while};

fn block_on<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

fn terminate_refused() -> laravel::Error {
    laravel::Error::msg("permission denied to terminate process")
}

/// The loop is tested with its own predicate, and the server's codes by `in_use` below.
fn retry_on_terminate(error: &laravel::Error) -> bool {
    in_use(Some("42501"), &error.to_string())
}

fn no_wait(_: Duration) -> Ready<()> {
    ready(())
}

#[test]
fn in_use_is_read_from_the_code_and_message() {
    assert!(in_use(
        Some("55006"),
        "database is being accessed by other users"
    ));
    assert!(in_use(
        Some("42501"),
        "permission denied to terminate process"
    ));
    assert!(!in_use(Some("42501"), "permission denied for table x"));
    assert!(!in_use(Some("42P01"), "terminate"));
    assert!(!in_use(None, "terminate"));
    // Only a server error is retried; a plain message never is.
    assert!(!is_in_use(&terminate_refused()));
    assert_eq!(
        DROP_BACKOFF.iter().sum::<Duration>(),
        Duration::from_millis(1500)
    );
}

#[test]
fn a_drop_blocked_by_another_session_is_retried_then_succeeds() {
    let attempts = AtomicU32::new(0);
    let result = block_on(retry_while(
        [Duration::ZERO; 4],
        retry_on_terminate,
        no_wait,
        || {
            ready(if attempts.fetch_add(1, Ordering::SeqCst) < 2 {
                Err(terminate_refused())
            } else {
                Ok(())
            })
        },
    ));
    assert!(result.is_ok());
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
}

#[test]
fn retries_are_bounded() {
    let attempts = AtomicU32::new(0);
    let result = block_on(retry_while(
        [Duration::ZERO; 4],
        retry_on_terminate,
        no_wait,
        || {
            attempts.fetch_add(1, Ordering::SeqCst);
            ready(Err(terminate_refused()))
        },
    ));
    assert!(result.is_err());
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        5,
        "one attempt, then four retries"
    );
}

#[test]
fn other_errors_are_not_retried() {
    let attempts = AtomicU32::new(0);
    let result = block_on(retry_while(
        [Duration::ZERO; 4],
        retry_on_terminate,
        no_wait,
        || {
            attempts.fetch_add(1, Ordering::SeqCst);
            ready(Err(laravel::Error::msg("syntax error")))
        },
    ));
    assert!(result.is_err());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}
