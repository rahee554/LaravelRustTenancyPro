//! The tenant context carried in request extensions.

use std::sync::Arc;

use crate::pool::ReadTime;
use crate::tenant::Tenant;

/// The tenant a request was resolved to. Immutable; put into the request extensions by the
/// resolver and read by `TenantConnection`. Clients cannot set request extensions.
#[derive(Clone, Debug)]
pub struct TenantContext(Arc<Tenant>, ReadTime);

impl TenantContext {
    /// Wraps a resolved tenant. Crate-private: only the resolution path (`resolve_request`,
    /// `restore_tenant`) makes a context, so a [`Tenant`] becomes a
    /// [`TenantScope`](crate::scope::TenantScope) only if the loader returned it. The loader is the
    /// application's trusted registry (see `crate::scope`).
    ///
    /// The record counts as read just now; [`read_at`](Self::read_at) says when it was.
    pub(crate) fn new(tenant: Arc<Tenant>) -> Self {
        Self(tenant, ReadTime::now())
    }

    /// The same context, with the time its record was read from the central registry.
    pub(crate) fn read_at(self, read: ReadTime) -> Self {
        Self(self.0, read)
    }

    /// When the record was read.
    pub(crate) fn read(&self) -> ReadTime {
        self.1
    }

    /// The tenant, without the time.
    pub(crate) fn into_tenant(self) -> Arc<Tenant> {
        self.0
    }

    /// The tenant.
    pub fn tenant(&self) -> &Tenant {
        &self.0
    }
}
