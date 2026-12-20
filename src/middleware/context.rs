//! The tenant context carried in request extensions.

use std::sync::Arc;

use crate::tenant::Tenant;

/// The tenant a request was resolved to. Immutable; put into the request extensions by the
/// resolver and read by [`TenantConnection`]. Clients cannot set request extensions.
#[derive(Clone, Debug)]
pub struct TenantContext(Arc<Tenant>);

impl TenantContext {
    /// Wraps a resolved tenant. Crate-private: only the resolution path (`resolve_request`,
    /// `restore_tenant`) makes a context, so a [`Tenant`] becomes a
    /// [`TenantScope`](crate::scope::TenantScope) only if the loader returned it. The loader is the
    /// application's trusted registry (see `crate::scope`).
    pub(crate) fn new(tenant: Arc<Tenant>) -> Self {
        Self(tenant)
    }

    /// The tenant.
    pub fn tenant(&self) -> &Tenant {
        &self.0
    }
}
