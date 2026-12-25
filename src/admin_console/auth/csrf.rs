//! The checks on a change: the console's own `Origin` and the session's CSRF token. A small
//! form is the only body the console reads.

use laravel::http::{Request, header};
use laravel::validation::FromInput;

use crate::admin_console::front::Arrival;
use crate::admin_console::routes::Handler;
use crate::admin_console::secrets::token_matches;
use crate::admin_console::store::sessions::Session;

/// Largest form the console reads, in bytes.
const FORM_LIMIT: usize = 16 * 1024;
/// The homepage form: twenty sections of 4,000 characters, percent-encoded.
pub(crate) const LARGE_FORM_LIMIT: usize = 1536 * 1024;

/// The largest form `handler` reads.
pub(crate) fn limit_of(handler: Handler) -> usize {
    match handler {
        Handler::HomepageSave => LARGE_FORM_LIMIT,
        _ => FORM_LIMIT,
    }
}

#[laravel::input]
struct CsrfForm {
    csrf: Option<String>,
}

/// Whether exactly one `Origin` header names the console. Absent and `null` are refused.
pub(crate) fn same_origin(arrival: &Arrival, request: &Request) -> bool {
    let expected = if arrival.loopback {
        request.origin()
    } else {
        format!("https://{}", arrival.host)
    };
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let first = origins.next();
    origins.next().is_none()
        && first.is_some_and(|origin| origin.as_bytes().eq_ignore_ascii_case(expected.as_bytes()))
}

/// Whether the form carries this session's token.
pub(crate) async fn token(session: &Session, request: &mut Request, limit: usize) -> bool {
    form_within::<CsrfForm>(request, limit)
        .await
        .and_then(|form| form.csrf)
        .is_some_and(|sent| token_matches(&sent, &session.csrf))
}

/// The URL-encoded form of the body. `None`, without reading it, when it is of another kind, has
/// no `Content-Length` or is larger than [`FORM_LIMIT`].
pub(crate) async fn form<T: FromInput>(request: &mut Request) -> Option<T> {
    form_within(request, FORM_LIMIT).await
}

/// [`form`] for a route with a larger form.
pub(crate) async fn form_within<T: FromInput>(request: &mut Request, limit: usize) -> Option<T> {
    let kind = request.header(header::CONTENT_TYPE)?;
    if !kind.starts_with("application/x-www-form-urlencoded") {
        return None;
    }
    let length: usize = request.header(header::CONTENT_LENGTH)?.parse().ok()?;
    if length > limit {
        return None;
    }
    request.load_input().await.ok()?;
    request.parse::<T>().ok()
}
