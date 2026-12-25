//! Whether visitors of a tenant in maintenance are stopped.

use super::report::Report;
use crate::maintenance::MaintenanceCache;
use crate::optional::optional;
use crate::request_path::unwired;

const AREA: &str = "maintenance";

pub(super) async fn check(report: &mut Report) {
    let cache = match unwired().await {
        Ok(Some(why)) => return report.fail(AREA, "visitors do not see maintenance", why),
        Ok(None) => optional::<MaintenanceCache>().await.ok().flatten(),
        Err(_) => None,
    };
    let Some(cache) = cache else {
        return report.fail(
            AREA,
            "the registered MaintenanceCache cannot be built",
            "check its registration in with_services",
        );
    };
    match cache.store().load().await {
        Ok(_) => report.ok(AREA, "visitors of a tenant in maintenance are stopped"),
        Err(_) => report.fail(
            AREA,
            "maintenance cannot be read, so every tenant request answers 503",
            "run `migrate` for the central database, and check that the account may read the \
             table `tenancy_maintenance`",
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use laravel::container::Registrar;

    use super::*;
    use crate::maintenance::MemoryMaintenanceStore;

    /// An application whose requests never ask about maintenance fails the check; one that cannot
    /// read the entries too, since every tenant request then answers 503.
    #[laravel::test]
    async fn maintenance_that_visitors_do_not_see_is_a_failure() {
        let findings = async |cache: Option<MaintenanceCache>| {
            let app = laravel::Application::configure()
                .replace_env(laravel::config::Env::default())
                .with_services(move |app: &mut Registrar| {
                    if let Some(cache) = cache {
                        app.instance(cache);
                    }
                })
                .create();
            app.scope(async || {
                let mut report = Report::default();
                check(&mut report).await;
                report
            })
            .await
        };
        let bare = findings(None).await;
        assert!(bare.failed());
        assert!(bare.json().contains("with_http(resolver, tenancy)"));
        let store = Arc::new(MemoryMaintenanceStore::new());
        let own = findings(Some(MaintenanceCache::with_default_ttl(store))).await;
        assert!(!own.failed(), "{}", own.json());
    }
}
