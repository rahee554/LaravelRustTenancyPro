//! The tenant loader and the backup code's connection lookup over the same rows.

use std::sync::Arc;

use super::row::{Central, Home};
use crate::backend::{BackendError, BoxFuture};
use crate::ops::backup::TenantConnections;
use crate::queue::TenantLoader;
use crate::tenant::{Tenant, TenantDatabase, TenantId};

/// Loads a tenant by id. A row that is unfinished or inconsistent is an error, never served; the
/// status is passed on, so only an active tenant is served.
#[derive(Clone)]
pub struct ModuleTenantLoader {
    central: Central,
    other: Option<Arc<dyn TenantLoader>>,
}

impl ModuleTenantLoader {
    pub(crate) fn new(central: Central, other: Option<Arc<dyn TenantLoader>>) -> Self {
        Self { central, other }
    }
}

impl TenantLoader for ModuleTenantLoader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            let Some(row) = self.central.fetch(id).await? else {
                return Ok(None);
            };
            let home = self.central.home(&row, self.other.is_some()).await?;
            match (home, &self.other) {
                (Home::Other, Some(other)) => other.load(id).await,
                _ => {
                    let unfinished = row.provisioning;
                    let tenant = self.central.tenant(row, home)?;
                    // Only a hand-edited row is both: a create activates after it finishes.
                    if unfinished && tenant.status.is_servable() {
                        return Err(BackendError::new(
                            "tenant cannot be loaded: its create is not finished",
                        ));
                    }
                    Ok(Some(tenant))
                }
            }
        })
    }
}

/// Where a tenant's database is, for `tenant:backup` and `tenant:restore`. The status is not
/// looked at: a suspended tenant can still be backed up.
#[derive(Clone)]
pub struct ModuleTenantConnections {
    central: Central,
    other: Option<Arc<dyn TenantConnections>>,
}

impl ModuleTenantConnections {
    pub(crate) fn new(central: Central, other: Option<Arc<dyn TenantConnections>>) -> Self {
        Self { central, other }
    }
}

impl TenantConnections for ModuleTenantConnections {
    fn connection<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TenantDatabase>, BackendError>> {
        Box::pin(async move {
            let Ok(id) = TenantId::new(tenant_id) else {
                return Ok(None);
            };
            let Some(row) = self.central.fetch(&id).await? else {
                return Ok(None);
            };
            let home = self.central.home(&row, self.other.is_some()).await?;
            match (home, &self.other) {
                (Home::Other, Some(other)) => other.connection(tenant_id).await,
                _ => Ok(Some(self.central.tenant(row, home)?.database)),
            }
        })
    }
}
