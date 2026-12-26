//! Records from before a tenant's move to another database.
//!
//! The maintenance snapshot names the tenants that moved lately ([`crate::moves`]). A server that
//! had the tenant's record cached reads it again when it first sees such a move. The tenant was in
//! maintenance until the move was over, so no request got through with the old record before.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::maintenance::MaintenanceCache;
use crate::middleware::TenantContext;
use crate::optional::optional;
use crate::pool::ReadTime;
use crate::registry::TenantRegistry;

/// The last move of each tenant this process has seen, and when it saw it.
#[derive(Default)]
pub(super) struct Moved(Mutex<BTreeMap<String, (String, ReadTime)>>);

impl Moved {
    /// Whether `context` holds a record that may be older than the tenant's last move. The record
    /// is then no longer in `registry`.
    ///
    /// `cache` is the middleware's own; without one the container's is asked, as for maintenance.
    /// A snapshot that cannot be read is no answer here; the maintenance check that follows
    /// refuses the request.
    pub(super) async fn outdated(
        &self,
        cache: Option<&MaintenanceCache>,
        registry: &TenantRegistry,
        context: &TenantContext,
    ) -> bool {
        let snapshot = match cache {
            Some(cache) => cache.snapshot().await,
            None => match optional::<MaintenanceCache>().await {
                Ok(Some(cache)) => cache.snapshot().await,
                _ => return false,
            },
        };
        let Ok(snapshot) = snapshot else {
            return false;
        };
        let id = &context.tenant().id;
        let Some(text) = snapshot.moved(id) else {
            return false;
        };
        let seen = {
            let mut moves = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
            match moves.get(id.as_str()) {
                Some((known, at)) if known == text => *at,
                _ => {
                    let at = ReadTime::now();
                    moves.insert(id.as_str().to_owned(), (text.to_owned(), at));
                    at
                }
            }
        };
        // A read that began before the move was seen may have the old record, also when another
        // request saw the move first.
        let outdated = !seen.is_before(context.read());
        if outdated {
            registry.forget_read(context);
        }
        outdated
    }
}
