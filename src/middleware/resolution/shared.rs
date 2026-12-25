//! What [`InitializeTenancy`] shares with the maintenance page in front of the application, so that
//! both name the same tenant for a request and use one cache.

use std::any::Any;
use std::sync::Arc;

use super::{InitializeTenancy, StatusWatch};
use crate::backend::TenancyBackend;
use crate::maintenance::MaintenanceCache;
use crate::queue::TenantLoader;
use crate::registry::TenantRegistry;
use crate::resolver::TenantResolver;

/// Read off the resolver step of `with_http` when it is an [`InitializeTenancy`].
#[derive(Clone)]
pub(crate) struct ResolverParts {
    pub(crate) resolver: Arc<dyn TenantResolver>,
    pub(crate) backend: Arc<dyn TenancyBackend>,
    pub(crate) loader: Arc<dyn TenantLoader>,
    pub(crate) tenant_header: String,
    pub(crate) vary_on: String,
    pub(crate) registry: TenantRegistry,
    pub(in crate::middleware) watch: Arc<StatusWatch>,
    /// The cache of `with_maintenance`.
    pub(crate) maintenance: Option<MaintenanceCache>,
}

impl ResolverParts {
    /// `None` for a step of the application's own.
    pub(crate) fn of(step: &dyn Any) -> Option<Self> {
        let step = step.downcast_ref::<InitializeTenancy>()?;
        Some(Self {
            resolver: step.resolver.clone(),
            backend: step.backend.clone(),
            loader: step.loader.clone(),
            tenant_header: step.tenant_header.clone(),
            vary_on: step.vary_on.clone(),
            registry: step.registry.clone(),
            watch: step.watch.clone(),
            maintenance: step.maintenance.clone(),
        })
    }
}
