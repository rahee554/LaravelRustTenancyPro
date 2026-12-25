// Adapted from laravel-rust-tenancy, src/database/postgres.rs (`DROP_BACKOFF`, `retry_while`,
// `in_use`). MIT License, Copyright (c) 2026 Jonathan MacGregor; see
// references/laravel-rust-tenancy/LICENSE. Changed: the wait is injected, so tests need no
// runtime, and the server error is read through the framework 0.5.0 `DatabaseError`.

//! Retrying a forced drop while another session holds the database.

use std::future::Future;
use std::time::Duration;

use laravel::db::DatabaseError;

/// The waits between attempts at a forced drop that failed because another session was
/// connected: five attempts over about 1.5 seconds.
pub(crate) const DROP_BACKOFF: [Duration; 4] = [
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
];

/// Runs `attempt`, and again after each wait in `backoff` while `retry` says its error should be
/// retried. Any other error, and the last attempt's, is returned as it is. `sleep` performs a
/// wait; production passes `laravel::task::sleep`.
pub(crate) async fn retry_while<F, Fut, S, SFut>(
    backoff: impl IntoIterator<Item = Duration>,
    retry: impl Fn(&laravel::Error) -> bool,
    mut sleep: S,
    mut attempt: F,
) -> laravel::Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = laravel::Result<()>>,
    S: FnMut(Duration) -> SFut,
    SFut: Future<Output = ()>,
{
    let mut waits = backoff.into_iter();
    loop {
        match attempt().await {
            Err(error) if retry(&error) => match waits.next() {
                Some(wait) => sleep(wait).await,
                None => return Err(error),
            },
            done => return done,
        }
    }
}

/// Whether `error` is PostgreSQL refusing a drop because another session is connected. The
/// framework wraps a server error as a `DatabaseError` with the query as context
/// (`laravel-rust-database-0.5.0/src/db/diagnostics.rs:54-65`), and `downcast_ref` looks through
/// that context (`laravel-rust-core-0.5.0/src/error.rs:301-310`).
pub(crate) fn is_in_use(error: &laravel::Error) -> bool {
    error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .is_some_and(|server| in_use(server.code.as_deref(), &server.message))
}

/// The SQLSTATE when the server itself refused a statement. `None` means the failure was elsewhere,
/// such as a lost connection, so whether the statement took effect is unknown.
pub(crate) fn server_code(error: &laravel::Error) -> Option<&str> {
    error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error)
        .and_then(|server| server.code.as_deref())
}

/// [`is_in_use`]'s verdict on a server error's SQLSTATE and message: `55006` (object in use), or
/// `42501` (insufficient privilege) raised for terminating another role's session. `DROP DATABASE
/// ... WITH (FORCE)` can terminate only the sessions the dropping role may signal.
pub(crate) fn in_use(code: Option<&str>, message: &str) -> bool {
    match code {
        Some("55006") => true,
        Some("42501") => message.contains("terminate"),
        _ => false,
    }
}
