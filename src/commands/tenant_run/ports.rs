//! What the application may have registered in the container for `tenant:run`.

use laravel::container::Inject;

use crate::backend::{BackendResult, BoxFuture};
use crate::maintenance::{
    MaintenanceScope, MaintenanceSnapshot, MaintenanceState, MaintenanceStore,
};
pub(crate) use crate::optional::optional as registered;
use crate::run_each::TenantSource;

/// A port from the container, as the run takes it.
pub(crate) struct Registered<T: ?Sized + Send + Sync + 'static>(pub(crate) Inject<T>);

impl TenantSource for Registered<dyn TenantSource> {
    fn page<'a>(
        &'a self,
        after: Option<&'a str>,
        limit: usize,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        self.0.page(after, limit)
    }
}

impl MaintenanceStore for Registered<dyn MaintenanceStore> {
    fn load(&self) -> BoxFuture<'_, BackendResult<MaintenanceSnapshot>> {
        self.0.load()
    }

    fn put<'a>(
        &'a self,
        scope: &'a MaintenanceScope,
        state: &'a MaintenanceState,
    ) -> BoxFuture<'a, BackendResult<()>> {
        self.0.put(scope, state)
    }

    fn remove<'a>(&'a self, scope: &'a MaintenanceScope) -> BoxFuture<'a, BackendResult<bool>> {
        self.0.remove(scope)
    }
}
