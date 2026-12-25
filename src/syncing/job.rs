//! The queued sync, for a push when a central row changes.

use laravel::queue::{Queueable, job};

use super::{SyncOptions, sync};
use crate::tenant::TenantId;

/// Syncs one resource from the queue. It is central work: dispatch it from central code, after
/// the central change is committed. A job dispatched from inside a tenant carries that tenant's
/// marker and is refused.
///
/// ```ignore
/// laravel::queue::dispatch(SyncJob::all("plans")).await?;
/// ```
#[derive(Debug, Queueable)]
pub struct SyncJob {
    resource: String,
    tenants: Vec<String>,
    delete: bool,
}

impl SyncJob {
    /// Every tenant of the resource.
    pub fn all(resource: impl Into<String>) -> Self {
        Self {
            resource: resource.into(),
            tenants: Vec::new(),
            delete: false,
        }
    }

    /// Only these tenants. An empty list means every tenant of the resource.
    #[must_use]
    pub fn only(mut self, tenants: impl IntoIterator<Item = TenantId>) -> Self {
        self.tenants = tenants
            .into_iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        self
    }

    /// Also deletes the rows the sync inserted that are no longer chosen.
    #[must_use]
    pub fn delete(mut self) -> Self {
        self.delete = true;
        self
    }
}

#[job(name = "tenancy_pro.sync.v1", tries = 5, backoff = [30.seconds(), 2.minutes()])]
impl SyncJob {
    async fn handle(self) -> laravel::Result<()> {
        let tenants = self
            .tenants
            .iter()
            .map(|id| TenantId::new(id.as_str()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let options = SyncOptions {
            delete: self.delete,
            dry_run: false,
        };
        let report = sync(&self.resource, &tenants, options).await?;
        // A retry runs every tenant again, which changes nothing that is up to date.
        match report.failed() {
            0 => Ok(()),
            failed => Err(laravel::Error::msg(format!(
                "syncing `{}` failed for {failed} tenants",
                self.resource
            ))),
        }
    }
}
