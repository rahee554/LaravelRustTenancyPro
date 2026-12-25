//! `TenantMembersOnly`: the sign-in check for users who are not stored in the tenant's own database.

use std::fmt;
use std::marker::PhantomData;

use laravel::auth::Authenticatable;
use laravel::http::{Middleware, Next, Request, Response};

use super::guard::restart;
use super::page::refused;
use crate::middleware::{TenantContext, not_found};
use crate::tenant::TenantId;

/// A user type whose users belong to some tenants and not to others.
pub trait TenantMember: Authenticatable {
    /// Whether this user may be signed in on `tenant`. Read it from a tenant column on the user, or
    /// from a membership table through a named connection.
    fn belongs_to(&self, tenant: &TenantId) -> impl Future<Output = laravel::Result<bool>> + Send;
}

/// Middleware for routes in the `web` group: a signed-in user who does not belong to the tenant of
/// the request loses the session and gets 403. A guest passes.
///
/// With users in each tenant's own database you do not need it: another tenant's session is dropped
/// by [`TenantSessionGuard`](crate::TenantSessionGuard), and a user is looked up in the tenant's own
/// table. You need it when your user type reads one table for all tenants, such as a central one:
/// there, user 7 is the same person on every tenant.
///
/// ```ignore
/// route.middleware(TenantMembersOnly::<User>::new()).group(|route| { /* ... */ });
/// ```
pub struct TenantMembersOnly<U>(PhantomData<fn() -> U>);

impl<U> TenantMembersOnly<U> {
    /// The middleware for the user type of your session guard.
    #[must_use]
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<U> Default for TenantMembersOnly<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U> fmt::Debug for TenantMembersOnly<U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TenantMembersOnly")
    }
}

impl<U: TenantMember> Middleware for TenantMembersOnly<U> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(context) = request.extension::<TenantContext>().cloned() else {
            return Ok(not_found());
        };
        let tenant = &context.tenant().id;
        if let Some(user) = request.user::<U>().await?
            && !user.belongs_to(tenant).await?
        {
            restart(request.session()?, tenant)?;
            tracing::warn!(tenant = %tenant, "a signed-in user is not a member of the tenant");
            return Ok(refused("You cannot sign in here."));
        }
        Ok(next.run(request).await)
    }
}
