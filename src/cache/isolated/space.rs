//! Whose entries the running code may use.

use std::future::Future;

use laravel::http::{Middleware, Next, Request, Response};

use super::keys::Space;
use super::setup::{CENTRAL_STORE, WORKER_KEYS};
use crate::tenancy::{NoTenant, cache_tenant};

tokio::task_local! {
    /// Set while the running future is one that [`in_central_cache`] was given.
    static CENTRAL: ();
}

/// Runs `work` with the central entries behind the tenant-aware default store, for central code
/// that calls framework functions without a choice of store: `Throttle`, `laravel::rate_limit`,
/// `Passwords` and `Auth::attempt(..).throttle(..)`.
///
/// It changes nothing inside a tenant: there the tenant's own entries are used, also in here. It
/// covers `work` itself, not tasks that `work` starts. Where a store can be named, prefer
/// `cache::store("central")`.
pub fn in_central_cache<F: Future>(work: F) -> impl Future<Output = F::Output> {
    CENTRAL.scope((), work)
}

/// Middleware that runs the rest of a central route in [`in_central_cache`]. Put it in front of
/// `Throttle` and of the routes that sign operators in or reset their passwords.
///
/// A tenant's request keeps the tenant's own entries, so a wrongly placed one cannot join them.
#[derive(Clone, Copy, Debug, Default)]
pub struct CentralCache;

impl Middleware for CentralCache {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        Ok(in_central_cache(next.run(request)).await)
    }
}

/// The space of the running code: its tenant, or the central one where the code asked for it.
///
/// `worker` says that only a queue worker's own keys are used and the application allows them.
pub(super) fn here(worker: bool) -> laravel::Result<Space> {
    match cache_tenant() {
        Ok(id) => Ok(Space::Tenant(id)),
        Err(NoTenant::Missing) if worker || CENTRAL.try_with(|()| ()).is_ok() => Ok(Space::Central),
        Err(reason) => Err(laravel::Error::msg(format!(
            "the tenant cache store refuses this call: {reason}. Central code uses \
             `cache::store(\"{CENTRAL_STORE}\")` or `cache::in_central_cache`; queue workers need \
             {WORKER_KEYS}=true for `queue:restart`, `queue:pause` and `max_errors`"
        ))),
    }
}
