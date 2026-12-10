//! The tenant context carried in request extensions.

use std::sync::Arc;

use crate::tenant::Tenant;

/// The tenant a request was resolved to. Immutable; put into the request extensions by the
/// resolver and read by [`TenantConnection`]. Clients cannot set request extensions.
#[derive(Clone, Debug)]
pub struct TenantContext(Arc<Tenant>);

impl TenantContext {
    /// Wraps a resolved tenant.
    pub fn new(tenant: Arc<Tenant>) -> Self {
        Self(tenant)
    }

    /// The tenant.
    pub fn tenant(&self) -> &Tenant {
        &self.0
    }
}
