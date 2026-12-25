//! Persistence of a tenant's enabled modules: the [`ModuleStore`] port and the
//! [`ModuleAssignments`] service that applies the catalog rules before writing.

use std::fmt;
use std::future::Future;

use crate::modules::{ModuleCatalog, ModuleError, TenantModules};
use crate::scope::TenantScope;

/// Why loading or changing a tenant's modules failed. `E` is the store's own error type.
#[derive(Debug)]
#[non_exhaustive]
pub enum AssignmentError<E> {
    /// The catalog rules refused the change, or a stored key is not in the catalog.
    Module(ModuleError),
    /// The store failed.
    Store(E),
}

impl<E: fmt::Display> fmt::Display for AssignmentError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Module(err) => err.fmt(f),
            Self::Store(err) => write!(f, "module store failed: {err}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for AssignmentError<E> {}

/// Persistence port for the central `tenant_modules` table (D-003). Core is implicit and is never
/// stored. A MySQL implementation belongs to the application or a later task.
pub trait ModuleStore: Send + Sync {
    /// The store's own error type.
    type Error: std::error::Error + Send + Sync + 'static;

    /// The `module_key` of every row for the tenant.
    fn load(
        &self,
        tenant: &TenantScope,
    ) -> impl Future<Output = Result<Vec<String>, Self::Error>> + Send;

    /// Inserts rows for the tenant. A key that already has a row is left as it is. `enabled_by`
    /// is the actor id for the `enabled_by` column. The implementation sets `enabled_at` to the
    /// current time.
    fn insert(
        &self,
        tenant: &TenantScope,
        modules: &[String],
        enabled_by: Option<&str>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Deletes the row for one module. Never drops module data.
    fn remove(
        &self,
        tenant: &TenantScope,
        module: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// Loads, enables and disables a tenant's modules. Every change goes through the
/// [`ModuleCatalog`] rules and is validated before anything is written.
///
/// A change is a read followed by a write, not one transaction. Two concurrent changes for the
/// same tenant can both pass validation against the same starting set, so serialise changes per
/// tenant (for example with a database lock) where that matters.
#[derive(Debug, Clone)]
pub struct ModuleAssignments<S> {
    catalog: ModuleCatalog,
    store: S,
}

impl<S: ModuleStore> ModuleAssignments<S> {
    /// Pairs a validated catalog with a store.
    pub fn new(catalog: ModuleCatalog, store: S) -> Self {
        Self { catalog, store }
    }

    /// Reads the tenant's rows and builds its [`TenantModules`] (core added, dependencies
    /// closed). A stored key the catalog does not know is an error, so a tenant never silently
    /// gets a module that was removed from the catalog.
    pub async fn load(
        &self,
        tenant: &TenantScope,
    ) -> Result<TenantModules, AssignmentError<S::Error>> {
        let rows = self
            .store
            .load(tenant)
            .await
            .map_err(AssignmentError::Store)?;
        TenantModules::from_selection(&self.catalog, rows.iter().map(String::as_str))
            .map_err(AssignmentError::Module)
    }

    /// Enables a module and its dependency closure. Returns the keys newly enabled; nothing is
    /// written when there are none.
    ///
    /// This does not seed. First-enable seeding needs a seed ledger, the module seeders and the
    /// tenant's `SeedTarget`, none of which this service holds, so the caller must pass the
    /// returned keys to `seeding::on_modules_enabled` afterwards. Skipping that leaves the module
    /// enabled but its seed data absent.
    pub async fn enable(
        &self,
        tenant: &TenantScope,
        module: &str,
        enabled_by: Option<&str>,
    ) -> Result<Vec<String>, AssignmentError<S::Error>> {
        let mut modules = self.load(tenant).await?;
        let added = modules
            .enable(&self.catalog, module)
            .map_err(AssignmentError::Module)?;
        if !added.is_empty() {
            self.store
                .insert(tenant, &added, enabled_by)
                .await
                .map_err(AssignmentError::Store)?;
        }
        Ok(added)
    }

    /// Disables a module. Refused while another enabled module needs it; core cannot be
    /// disabled. Returns whether a module was removed.
    pub async fn disable(
        &self,
        tenant: &TenantScope,
        module: &str,
    ) -> Result<bool, AssignmentError<S::Error>> {
        let mut modules = self.load(tenant).await?;
        let removed = modules
            .disable(&self.catalog, module)
            .map_err(AssignmentError::Module)?;
        if removed {
            self.store
                .remove(tenant, module)
                .await
                .map_err(AssignmentError::Store)?;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests;
