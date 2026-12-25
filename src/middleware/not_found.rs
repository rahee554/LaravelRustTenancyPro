//! The one not-found response for every refused tenant or site request (SITE-001-F1).
//!
//! An unknown host, a tenant that is not servable (suspended, provisioning), a tenant without a
//! site profile, a missing asset, a central host on a tenant-only route and a request without a
//! tenant context must be indistinguishable to a client: the same status, content type, headers
//! and body. Otherwise a client could tell an existing but suspended tenant from a host nobody
//! owns. Every 404 this crate produces is built from the constants below, by
//! [`not_found`] (feature `laravel`) or by [`SiteResponse::not_found`](crate::site::SiteResponse::not_found)
//! (framework-independent, and converted back to [`not_found`] when sent).
//!
//! # Cache headers: on every refusal, never only on some
//!
//! - `Cache-Control: no-store` is part of the response itself. A 404 for one tenant's host must
//!   never be stored and replayed for another (or after the tenant is reactivated). `no-store`
//!   forbids every cache, shared and private, from keeping it; `InitializeTenancy` keeps a
//!   `Cache-Control` the response already has, so `no-store` is never weakened.
//! - `Vary` names the configured tenant header, which only `InitializeTenancy` knows. It adds
//!   `Vary` to every response it returns, its own refusal included, so a refusal before the
//!   tenant is known (unknown host) and one after (suspended tenant, no profile) leave it with the
//!   same headers. A refusal that does not pass through `InitializeTenancy` (the provider without
//!   HTTP tenancy) has no `Vary`; it is `no-store`, so no cache keys it anyway.
//!
//! Requests that match no route at all get the framework's own 404 before any tenancy code
//! runs. That answer does not depend on the host, so it reveals nothing about tenants.
//!
//! Framework facts (laravel-rust-http 0.5.0, verified in the registry source):
//! - A middleware `Err` becomes an empty response carrying a `PendingError`
//!   (`laravel-rust-core-0.5.0/src/errors/report.rs:219-226`) that the error boundary renders
//!   later, by content negotiation and debug mode (`src/errors/boundary.rs:177-206`). An `Ok`
//!   response without a `PendingError` passes the boundary unchanged (`boundary.rs:135-155`), so
//!   refusals return `Ok(not_found())` to keep the bytes fixed.
//! - `Response::new`, `with_status` and `with_header` (`src/http/response.rs:34`, `:57`;
//!   `src/http/response_headers.rs:189`); `&'static [u8]` is an `IntoResponse`
//!   (`src/http/into_response.rs:173`).

/// Status of the not-found response.
pub const NOT_FOUND_STATUS: u16 = 404;
/// `Content-Type` of the not-found response.
pub const NOT_FOUND_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
/// Body of the not-found response. Fixed: no tenant, host, path or reason.
pub const NOT_FOUND_BODY: &[u8] = b"Not Found";
/// Headers of the not-found response besides `Content-Type`.
pub const NOT_FOUND_HEADERS: [(&str, &str); 2] = [
    ("X-Content-Type-Options", "nosniff"),
    ("Cache-Control", "no-store"),
];

/// The canonical not-found response. Every tenant or site refusal in this crate returns it as
/// `Ok(not_found())`, never as an error for the framework to render.
#[cfg(feature = "laravel")]
pub fn not_found() -> laravel::http::Response {
    let mut response = laravel::http::Response::new(NOT_FOUND_BODY)
        .with_status(NOT_FOUND_STATUS)
        .with_header("content-type", NOT_FOUND_CONTENT_TYPE);
    for (name, value) in NOT_FOUND_HEADERS {
        response = response.with_header(name, value);
    }
    response
}
