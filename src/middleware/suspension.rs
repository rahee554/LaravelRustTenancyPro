//! What a visitor of a suspended tenant is told. By default nothing: the answer is the same 404
//! as for a host nobody owns. Only a message an operator chose to show changes that, and only
//! for a tenant named by its domain: anybody can guess an id in a path or a header.

use laravel::http::Response;

use super::resolution::ResolveRequestError;
use super::unavailable::refusal;
use crate::backend::BoxFuture;
use crate::resolver::{RequestParts, TenantKey, TenantResolver};

/// Registered as `dyn SuspensionNotice`; the Admin Console registers its own.
pub trait SuspensionNotice: Send + Sync {
    /// The message for visitors of `host`, whose tenant cannot be served; `None` to keep the
    /// not-found answer.
    fn message<'a>(&'a self, host: &'a str) -> BoxFuture<'a, Option<String>>;
}

/// The answer for a tenant that cannot be served.
pub(super) async fn refused(resolver: &dyn TenantResolver, parts: &RequestParts) -> Response {
    let domain = match resolver.resolve(parts) {
        Ok(Some(TenantKey::Domain(domain))) => Some(domain),
        _ => None,
    };
    if let Some(domain) = domain
        && let Some(response) = notice(domain.as_str()).await
    {
        return response;
    }
    refusal(ResolveRequestError::NotServable)
}

/// The answer with a message, when one is registered for `host`.
async fn notice(host: &str) -> Option<Response> {
    let notices = laravel::resolve::<dyn SuspensionNotice>().await.ok()?;
    let message = notices.message(host).await?;
    Some(
        Response::new(message)
            .with_status(403)
            .with_header("content-type", "text/plain; charset=utf-8")
            .with_header("x-content-type-options", "nosniff")
            .with_header("cache-control", "no-store"),
    )
}

#[cfg(test)]
mod tests;
