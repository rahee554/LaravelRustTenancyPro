//! The check of a tenant-signed URL, as route middleware.

use laravel::http::{Middleware, Next, Request, Response};

use crate::middleware::{TenantContext, not_found};
use crate::signed::{SignedError, TENANT_PARAMETER, check_request};

/// Lets a request through only with a valid signature whose `_tenant` is the resolved tenant.
/// Put it behind the tenancy middleware. Without a tenant: the canonical 404. A bad, expired or
/// other tenant's link: 403.
#[derive(Clone, Copy, Debug, Default)]
pub struct ValidateTenantSignature;

impl Middleware for ValidateTenantSignature {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(context) = request.extension::<TenantContext>().cloned() else {
            return Ok(not_found());
        };
        let ignored = laravel::config()
            .app
            .signed_url_ignore
            .iter()
            .any(|name| name == TENANT_PARAMETER);
        let outcome = check_request(
            ignored,
            request.has_valid_signature(),
            request.uri().query().unwrap_or_default(),
            Some(&context.tenant().id),
        );
        match outcome {
            Ok(()) => Ok(next.run(request).await),
            // A configuration error, not the visitor's.
            Err(error @ SignedError::Ignored) => Err(laravel::Error::msg(error.to_string())),
            Err(_) => Err(laravel::abort(403)),
        }
    }
}
