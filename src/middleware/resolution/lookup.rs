//! From request parts to a servable tenant, through the registry cache for a domain key.

use std::sync::Arc;

use super::ResolveRequestError;
use crate::backend::TenancyBackend;
use crate::domain::Domain;
use crate::middleware::TenantContext;
use crate::pool::ReadTime;
use crate::queue::TenantLoader;
use crate::registry::{RegistryError, TenantRegistry};
use crate::resolver::{RequestParts, TenantKey, TenantResolver};
use crate::tenant::{Tenant, TenantId};

/// Resolves `parts` to a tenant with a one-off registry, so nothing is cached between calls.
/// Same rules as [`resolve_cached`]; the middleware uses that one with its shared registry.
pub async fn resolve_request(
    resolver: &dyn TenantResolver,
    backend: &dyn TenancyBackend,
    loader: &dyn TenantLoader,
    parts: &RequestParts,
) -> Result<TenantContext, ResolveRequestError> {
    let registry = TenantRegistry::default();
    resolve_cached(&registry, resolver, backend, loader, parts).await
}

/// Resolves `parts` to a servable tenant, consulting `registry` before the central database for
/// a domain key. Pure apart from the registry, backend and loader calls, so it can be tested
/// without a request.
pub async fn resolve_cached(
    registry: &TenantRegistry,
    resolver: &dyn TenantResolver,
    backend: &dyn TenancyBackend,
    loader: &dyn TenantLoader,
    parts: &RequestParts,
) -> Result<TenantContext, ResolveRequestError> {
    let key = resolver
        .resolve(parts)
        .map_err(|_| ResolveRequestError::Refused)?
        .ok_or(ResolveRequestError::Unknown)?;
    match key {
        TenantKey::Domain(domain) => registry
            .lookup_context(domain.as_str(), |domain| {
                load_for_domain(backend, loader, domain)
            })
            .await
            .map_err(registry_refusal),
        TenantKey::Id(id) => {
            let (loaded, read) = ReadTime::of(|| loader.load(&id)).await;
            let tenant = loaded
                .map_err(|_| ResolveRequestError::Lookup)?
                .filter(|tenant| tenant.id == id)
                .ok_or(ResolveRequestError::Unknown)?;
            if !tenant.status.is_servable() {
                return Err(ResolveRequestError::NotServable);
            }
            Ok(TenantContext::new(Arc::new(tenant)).read_at(read))
        }
    }
}

/// The registry's loader failure. Carries nothing: the client only sees a 404.
struct LookupFailed;

/// The central lookup for one host, run by the registry on a miss. `Ok(None)` (cached as unknown)
/// for a host no tenant owns, an owner with no tenant record, or a loader that returns another
/// tenant than the one asked for, which is refused, never served. A failure is `Err` (not cached).
async fn load_for_domain(
    backend: &dyn TenancyBackend,
    loader: &dyn TenantLoader,
    domain: Domain,
) -> Result<Option<Tenant>, LookupFailed> {
    let owner = backend
        .tenant_for_domain(&domain)
        .await
        .map_err(|_| LookupFailed)?;
    let Some(owner) = owner else {
        return Ok(None);
    };
    let id = TenantId::new(owner).map_err(|_| LookupFailed)?;
    let tenant = loader.load(&id).await.map_err(|_| LookupFailed)?;
    Ok(tenant.filter(|tenant| tenant.id == id))
}

fn registry_refusal(err: RegistryError<LookupFailed>) -> ResolveRequestError {
    match err {
        RegistryError::InvalidHost(_) => ResolveRequestError::Refused,
        RegistryError::NotFound => ResolveRequestError::Unknown,
        RegistryError::NotServable(_) => ResolveRequestError::NotServable,
        RegistryError::Loader(_) => ResolveRequestError::Lookup,
    }
}
