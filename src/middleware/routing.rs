//! The routing check: which connection a request may use, or why none.

use std::fmt;

use super::context::TenantContext;
use crate::pool::{ConnectionSink, PoolBudget, PoolError, PoolLease};
use crate::tenant::TenantStatus;

/// Why a request was not given a tenant connection. Messages carry no tenant data.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RoutingError {
    /// No tenant context: the request was not resolved to a tenant. Never served from the central
    /// connection.
    MissingTenant,
    /// The tenant's status does not allow serving requests.
    NotServable(TenantStatus),
    /// No pool could be leased.
    Pool(PoolError),
    /// The tenant's database settings (host or port) cannot be used, or it is a shared tenant
    /// ([`Tenant::shared`](crate::tenant::Tenant::shared)) and nothing serves those here. Checked
    /// before any pool is registered. Fixed message, no tenant data.
    InvalidSettings,
}

impl fmt::Display for RoutingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTenant => f.write_str("no tenant for this request"),
            Self::NotServable(_) => f.write_str("tenant is not available"),
            Self::Pool(e) => write!(f, "{e}"),
            Self::InvalidSettings => f.write_str("tenant database settings are invalid"),
        }
    }
}

impl std::error::Error for RoutingError {}

impl RoutingError {
    /// The HTTP status the middleware answers with: 404 when there is no servable tenant, 503
    /// when the pool budget is exhausted or the tenant's settings changed under a leased pool (both
    /// temporary), 500 when the tenant's settings are invalid or its open pool belongs to another
    /// database engine (a wiring error that retrying does not fix).
    pub fn status(&self) -> u16 {
        match self {
            Self::MissingTenant | Self::NotServable(_) => 404,
            Self::Pool(PoolError::Exhausted { .. } | PoolError::SettingsChanged) => 503,
            Self::Pool(PoolError::EngineMismatch) | Self::InvalidSettings => 500,
        }
    }
}

/// Decides the connection for one request: the lease on the context tenant's pool, or an error.
/// With no context nothing is registered and no connection name is produced, so the caller has
/// nothing to fall back to.
pub fn route(
    context: Option<&TenantContext>,
    pools: &PoolBudget,
    sink: &dyn ConnectionSink,
) -> Result<PoolLease, RoutingError> {
    let context = context.ok_or(RoutingError::MissingTenant)?;
    let tenant = context.tenant();
    if !tenant.status.is_servable() {
        return Err(RoutingError::NotServable(tenant.status));
    }
    // It has no database of its own (ADR-0014): never a pool, on no engine.
    if tenant.is_shared() {
        return Err(RoutingError::InvalidSettings);
    }
    pools
        .acquire_read(tenant, context.read(), sink)
        .map_err(RoutingError::Pool)
}
