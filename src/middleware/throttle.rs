//! A request limit counted per tenant.
//!
//! The framework's `Throttle` keys its count by bucket (or by its limits) and by user type and id,
//! client network, `by` value or `global`, never by tenant
//! (`laravel-rust-http-0.5.0/src/http/middleware/throttle.rs:184-213`). The bucket is part of the
//! key in all four cases, so putting the tenant id there separates every one of them.

use laravel::http::middleware::Throttle;
use laravel::http::{Middleware, Next, Request, Response};

use super::context::TenantContext;
use super::not_found::not_found;

/// Runs the framework's [`Throttle`] with a separate count for each tenant.
///
/// Attach it after the tenant is resolved. A request without a [`TenantContext`] gets the uniform
/// 404 of [`not_found`] and is not counted. Everything else is the framework's: the
/// `X-RateLimit-*` headers, the `429` and its `Retry-After`.
///
/// ```
/// # use laravel::routing::Router;
/// # async fn store() {}
/// use laravel::http::middleware::Throttle;
/// use laravel_rust_tenancy_pro::middleware::TenantThrottle;
///
/// # fn routes(route: &mut Router) {
/// route
///     .post("/messages", store)
///     .middleware(TenantThrottle::new("messages", Throttle::per_minute(60)));
/// # }
/// ```
///
/// Inside one tenant, throttles with the same bucket name and the same time window share a count,
/// as equal framework throttles do. `Throttle::global` then means "all clients of this tenant".
/// The name given here replaces a [`Throttle::bucket`] set on `throttle`.
#[derive(Clone, Debug)]
pub struct TenantThrottle {
    bucket: String,
    throttle: Throttle,
}

impl TenantThrottle {
    /// Counts requests with `throttle`, in the bucket `tenant:<id>:<bucket>` of the request's
    /// tenant.
    #[must_use]
    pub fn new(bucket: impl Into<String>, throttle: Throttle) -> Self {
        Self {
            bucket: bucket.into(),
            throttle,
        }
    }
}

impl Middleware for TenantThrottle {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(context) = request.extension::<TenantContext>() else {
            return Ok(not_found());
        };
        // A tenant id has no `:`, so no bucket name can reach another tenant's bucket.
        let bucket = format!("tenant:{}:{}", context.tenant().id, self.bucket);
        let throttle = self.throttle.clone().bucket(bucket);
        throttle.handle(request, next).await
    }
}

#[cfg(test)]
mod tests;
