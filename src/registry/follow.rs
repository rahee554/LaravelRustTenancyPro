//! Comparing the cache with the statuses another process may have written.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::Ordering;

use super::TenantRegistry;
use crate::tenant::TenantStatus;

impl TenantRegistry {
    /// The ids of the tenants in the cache.
    pub(crate) fn cached_tenants(&self) -> BTreeSet<String> {
        let ids = self.positive.iter();
        ids.map(|(_, context)| context.tenant().id.as_str().to_owned())
            .collect()
    }

    /// Drops every cached host of a tenant that has another status in `stored`, or that is in
    /// `asked` and no longer in `stored`. A status that cannot be read counts as another one: the
    /// next lookup then decides.
    pub(crate) fn drop_changed(&self, asked: &BTreeSet<String>, stored: &HashMap<String, String>) {
        let (asked, stored) = (asked.clone(), stored.clone());
        // Epoch first, as in `invalidate_tenant`: a load that is running may have the old status.
        self.epoch.fetch_add(1, Ordering::SeqCst);
        // Cannot fail: the cache is built with `support_invalidation_closures`.
        let _ = self.positive.invalidate_entries_if(move |_, context| {
            let tenant = context.tenant();
            let status = stored.get(tenant.id.as_str());
            let status = status.map(|text| text.parse::<TenantStatus>().ok());
            match status {
                Some(status) => status != Some(tenant.status),
                None => asked.contains(tenant.id.as_str()),
            }
        });
    }
}
