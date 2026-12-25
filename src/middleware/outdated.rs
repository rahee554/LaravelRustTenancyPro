//! A tenant moved to another database while the record from before the move is still cached. The
//! pool budget refuses that record; here it is dropped from the registry cache as well, so the
//! next request reads the new one instead of being refused until the time to live ends.

use laravel::http::Request;

use super::context::TenantContext;
use crate::pool::PoolBudget;
use crate::registry::TenantRegistry;

/// The registry a request's tenant came from. `InitializeTenancy` puts it next to the context.
#[derive(Clone)]
pub(crate) struct CachedIn(pub(crate) TenantRegistry);

/// Called for a refused request. Drops the tenant's record, and those read before it, only when
/// `pools` refuses it for its age: any other refusal keeps the cache, so a busy budget causes no
/// central queries.
pub(crate) fn forget_outdated(request: &Request, pools: &PoolBudget) {
    if let Some(context) = request.extension::<TenantContext>()
        && let Some(CachedIn(registry)) = request.extension::<CachedIn>()
        && pools.is_outdated(context.tenant(), context.read())
    {
        registry.forget_read(context);
    }
}
