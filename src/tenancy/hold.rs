//! Taking the tenant of the running code along into other work.

use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use laravel::context::Context;
use laravel_core::context::Internals as _;
use tokio::task::JoinHandle;

use super::state::{NoTenant, current_tenant};
use crate::pool::PoolLease;
use crate::tenant::TenantId;

/// The lease that the request, job or [`within_tenant`](super::within_tenant) call of a context
/// holds. Weak: the context may outlive that work, and must not keep the pool open by itself.
#[derive(Default)]
struct Lent(Mutex<Weak<PoolLease>>);

/// Lets [`hold()`] find `lease` from code that runs in the current context. Called by every path that
/// runs tenant code, next to the marker. An outer lease of the same context stays, because it is
/// the one that lives longest (a route can have the connection middleware twice).
pub(crate) fn lend(lease: &Arc<PoolLease>) {
    let Some(context) = Context::current() else {
        return;
    };
    let lent = context.local::<Lent>();
    let mut slot = lent.0.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.strong_count() == 0 {
        *slot = Arc::downgrade(lease);
    }
}

/// The tenant of the code that called [`hold()`]: its marker, its connection, and its pool, which
/// stays open for as long as this value, or work made from it, lives.
#[derive(Clone)]
pub struct HeldTenant {
    pub(super) context: Context,
    pub(super) lease: Arc<PoolLease>,
}

impl fmt::Debug for HeldTenant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("HeldTenant").field(self.tenant()).finish()
    }
}

/// Holds the tenant of the running code, to run other work in it later. [`spawn`] and
/// [`stream()`](super::stream()) are the short forms for the two common cases.
///
/// The producer of a streamed response is a task of its own, so give it the tenant:
///
/// ```ignore
/// async fn export() -> laravel::Result<Streamed> {
///     let tenant = tenancy::hold()?;
///     Ok(Streamed::channel(move |sender| {
///         tenant.run(async move { sender.send(first_page().await?).await })
///     }))
/// }
/// ```
///
/// # Errors
///
/// [`NoTenant`] when the code is in no tenant, or when the request or job that held the tenant's
/// pool has ended already.
pub fn hold() -> Result<HeldTenant, NoTenant> {
    let context = Context::current().ok_or(NoTenant::OutsideApplication)?;
    let tenant = current_tenant()?;
    let lent = context.local::<Lent>();
    let lease = lent
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .upgrade()
        .filter(|lease| *lease.tenant() == tenant)
        .ok_or(NoTenant::Ended)?;
    Ok(HeldTenant {
        // The work may outlive the caller, so it is no part of the caller's transaction.
        context: context.without_database_transaction(),
        lease,
    })
}

impl HeldTenant {
    /// The tenant.
    pub fn tenant(&self) -> &TenantId {
        self.lease.tenant()
    }

    /// `future`, run in this tenant from its first poll to its end, and also while it is dropped.
    /// It has its own `context::on_finish` queue, which runs in the tenant when `future` is done.
    pub fn run<F: Future>(self, future: F) -> impl Future<Output = F::Output> {
        let Self { context, lease } = self;
        async move {
            let output = context.with_own_finish().run_work(future).await;
            drop(lease);
            output
        }
    }
}

/// Starts a task in the tenant of the running code, and keeps the tenant's pool open until the
/// task ends, also when the request ended long before.
///
/// Use it instead of `laravel::task::spawn` in tenant code. The rest is the same: a panic comes
/// back through the handle, dropping the handle does not cancel the task, and shutdown does not
/// wait for it. For work that shutdown should wait for, use
/// `laravel::task::background(tenancy::hold()?.run(..))`; for work that must happen, dispatch a job.
///
/// The task is no part of the caller's database transaction. A running task counts against
/// `TENANCY_PRO_MAX_ACTIVE_POOLS`.
///
/// ```ignore
/// tenancy::spawn(async move { rebuild_index().await })?;
/// ```
///
/// # Errors
///
/// [`NoTenant`] as for [`hold()`]. The task is not started.
pub fn spawn<F>(future: F) -> Result<JoinHandle<F::Output>, NoTenant>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    Ok(laravel::task::spawn(hold()?.run(future)))
}
