//! The answer for a failed tenant lookup, and the mapping from a resolution failure to a response.
//!
//! A tenant that does not exist, is not servable or was refused gets the canonical 404
//! ([`not_found`]). A lookup that failed (the central database or loader is down) says nothing
//! about the tenant, so it must not look like a 404: a CDN would cache that for every tenant and an
//! operator could not see the outage. It is a 503 with `Cache-Control: no-store` and `Retry-After`,
//! logged once at warn. The body and the log line are fixed text: no tenant id, host or error. It
//! is still a refusal: the request never falls back to the central database.

use laravel::http::Response;

use super::not_found::not_found;
use super::resolution::ResolveRequestError;

/// Status of the lookup-failure response.
pub(super) const UNAVAILABLE_STATUS: u16 = 503;
/// Fixed body of the lookup-failure response.
pub(super) const UNAVAILABLE_BODY: &str = "Service Unavailable";
/// Seconds a client is told to wait before retrying.
pub(super) const RETRY_AFTER_SECONDS: &str = "5";
/// The one log line for a failed lookup.
pub(super) const UNAVAILABLE_LOG: &str = "tenant lookup failed; answered 503";

/// The 503 for a failed lookup, logged once at warn.
fn unavailable() -> Response {
    tracing::warn!(target: "tenancy_pro::resolution", "{UNAVAILABLE_LOG}");
    Response::new(UNAVAILABLE_BODY)
        .with_status(UNAVAILABLE_STATUS)
        .with_header("content-type", "text/plain; charset=utf-8")
        .with_header("x-content-type-options", "nosniff")
        .with_header("cache-control", "no-store")
        .with_header("retry-after", RETRY_AFTER_SECONDS)
}

/// The response for a request that did not resolve to a tenant.
pub(super) fn refusal(err: ResolveRequestError) -> Response {
    match err {
        ResolveRequestError::Lookup => unavailable(),
        ResolveRequestError::Refused
        | ResolveRequestError::Unknown
        | ResolveRequestError::NotServable => not_found(),
    }
}
