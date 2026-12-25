//! The `TenantSessionGuard` middleware: binds each session to the tenant it was created under.
//!
//! Framework facts (laravel-rust 0.5.0, cargo registry source):
//!
//! - `StartSession` reads the session before the rest of the stack runs, puts it into the request
//!   extensions and saves it after the response (`laravel-rust-http-0.5.0/src/session/
//!   middleware.rs:59-122`). The default `web` group is `EncryptCookies`, `StartSession`,
//!   `PreventRequestForgery` (`src/http/middleware/pipeline.rs:996-997`), and
//!   `MiddlewareGroup::append` adds to the end (`:644-648`), so the guard runs after `StartSession` and before the handler.
//!   The provider prepends the resolver step and `TenantConnection` to the same group, so the
//!   whole group, session load and save included, runs on the tenant's connection.
//! - `Request::session` fails with a 500 when the route has no session (`src/session/request.rs:
//!   25-27`).
//! - `Session::get` returns `None` for a missing key or a value of another type, and `put` stores
//!   a dot-notation key (`src/session/mod.rs:149`, `:197-201`).
//! - `Session::invalidate` clears every attribute and gives a new id and CSRF token; `StartSession`
//!   then destroys the data stored under the old id (`src/session/mod.rs:307-321`).
//! - The guard reads no `Auth`, so it does not depend on whether `Auth` can be extracted on a route
//!   without a session.
//!
//! **Remember-me cookies.** The guard does not clear the `remember_web` cookie. `Auth` reads it
//! after the guard and accepts it only when the user with that id in the current tenant's database
//! has the same remember token and password hash (`src/auth/guard.rs:889-893`), so another tenant's cookie
//! signs nobody in. The exception is a tenant database copied from another tenant's: clear the
//! `remember_token` column of the copy.

use laravel::container::Registrar;
use laravel::http::{Middleware, Next, Request, Response};

use super::{GuardAction, TENANT_KEY, guard_action};
use crate::middleware::{TenantContext, not_found};

/// Middleware that drops a session created under another tenant, or under none.
///
/// Put it after `StartSession` (the provider appends it to the `web` group, see `register`).
/// For each request:
///
/// - no [`TenantContext`]: refused with the canonical not-found response before the handler runs.
///   It never falls back to an unbound session;
/// - the session's tenant id equals the request's tenant: the session is kept;
/// - any other value, or none: the session is invalidated (attributes, id and CSRF token are
///   replaced), stamped with the current tenant, and the request continues as a guest.
#[derive(Clone, Copy, Debug, Default)]
pub struct TenantSessionGuard;

impl Middleware for TenantSessionGuard {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(context) = request.extension::<TenantContext>() else {
            return Ok(not_found());
        };
        let current = &context.tenant().id;
        let session = request.session()?;
        let stored = session.get::<String>(TENANT_KEY);
        if guard_action(stored.as_deref(), current) == GuardAction::Reset {
            session.invalidate()?;
            session.put(TENANT_KEY, current.as_str());
        }
        Ok(next.run(request).await)
    }
}

/// Appends [`TenantSessionGuard`] to the `web` group. `Registrar::middleware` changes apply
/// before the application's own middleware callbacks
/// (`laravel-rust-0.5.0/src/container/registrar.rs:404-408`), so the application's later
/// additions run after the guard.
pub(crate) fn register(app: &mut Registrar) {
    app.middleware().web(|group| {
        group.append(TenantSessionGuard);
    });
}

#[cfg(test)]
mod tests;
