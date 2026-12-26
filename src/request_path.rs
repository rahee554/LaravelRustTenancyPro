//! What `TenancyServiceProvider` put in front of the tenant routes, for the parts of the package
//! that must know it: the maintenance command and the console, which may not say that visitors see
//! something they do not, and the check that follows other processes.
//!
//! **Maintenance needs no line in the application.** The provider registers one
//! [`MaintenanceCache`] in the container: the one of the `InitializeTenancy` given to `with_http`,
//! or else one over the central `tenancy_maintenance` table. Every `InitializeTenancy` without a
//! cache of its own asks that one, and so does a step of the provider behind a resolver step of the
//! application's own. A cache the application registers itself takes its place.
//!
//! A command runs in a process of its own. It asks what this application registers, and a web
//! server of the same release registers the same.

use std::sync::Arc;

use laravel::container::Registrar;

use crate::backend::BackendError;
use crate::maintenance::{
    MaintenanceCache, MaintenanceScope, MaintenanceStore, SqlMaintenanceStore,
};
use crate::middleware::ResolverParts;
use crate::optional::optional;

/// How long a process may take to follow what another one changed: a tenant's status, or the start
/// and end of maintenance with the default cache.
pub(crate) const FOLLOWED: &str = "about 30 seconds";

/// In the container: the connection of the central tables, as the tenancy stack names it.
#[derive(Debug, Clone)]
pub(crate) struct CentralName(pub(crate) String);

/// The connection of the central tables: the stack's, or the application's default.
pub(crate) async fn central_name() -> laravel::Result<String> {
    Ok(match optional::<CentralName>().await? {
        Some(named) => named.0.clone(),
        None => laravel::config().database.default.clone(),
    })
}

/// What runs before the `web` and `api` routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Front {
    /// The resolver step and the connection step.
    Tenancy,
    /// Nothing: the provider was built without `with_http`.
    NoHttp,
    /// Nothing: `TENANCY_PRO_ENABLED=false`.
    Off,
}

/// In the container when `TenancyServiceProvider` is used.
#[derive(Clone)]
pub(crate) struct RequestPath {
    pub(crate) front: Front,
    /// The store of the cache the provider made; an application's own cache has another.
    made: Option<Arc<dyn MaintenanceStore>>,
}

/// Registers the caches the request path uses, so that a change made in this process can clear
/// them, and what runs in front of the routes.
pub(crate) fn register(app: &mut Registrar, front: Front, resolver: Option<&ResolverParts>) {
    let own = resolver.and_then(|parts| parts.maintenance.clone());
    let made = own.is_none().then(|| {
        let store: Arc<dyn MaintenanceStore> = Arc::new(SqlMaintenanceStore::of_application());
        store
    });
    if let Some(cache) = own.or_else(|| made.clone().map(MaintenanceCache::with_default_ttl)) {
        app.instance(cache);
    }
    if let Some(parts) = resolver {
        app.instance(parts.registry.clone());
    }
    app.instance(RequestPath { front, made });
}

/// Whether the application has anything that can stop its visitors: `TenancyServiceProvider`, or a
/// maintenance cache of its own. Without either no tenant of it moves (`crate::moves`).
pub(crate) async fn is_known() -> laravel::Result<bool> {
    Ok(optional::<RequestPath>().await?.is_some()
        || optional::<MaintenanceCache>().await?.is_some())
}

/// Why no request of this application asks about maintenance: a sentence or two with the line that
/// is missing. `None` when requests ask.
///
/// Routes outside the `web` and `api` groups, with tenancy middleware of the application's own,
/// cannot be seen from here. An application says that it has them by registering its cache.
pub(crate) async fn unwired() -> laravel::Result<Option<&'static str>> {
    let path = optional::<RequestPath>().await?;
    let cache = optional::<MaintenanceCache>().await?;
    let made = path.as_ref().and_then(|path| path.made.as_ref());
    let own = |cache: &MaintenanceCache| !made.is_some_and(|m| Arc::ptr_eq(m, cache.store()));
    Ok(match path.as_ref().map(|path| path.front) {
        Some(Front::Off) => Some(OFF),
        Some(Front::Tenancy) => None,
        Some(Front::NoHttp) | None => {
            let declared = cache.is_some_and(|cache| own(&cache));
            (!declared).then_some(NO_HTTP)
        }
    })
}

/// Why visitors do not see the entry of a tenant or of all tenants that was just written, or still
/// see one that was just removed. `None` when they see it, each server within [`FOLLOWED`].
///
/// # Errors
///
/// The entry could not be read back.
pub(crate) async fn unseen(
    scope: &MaintenanceScope,
    on: bool,
) -> Result<Option<&'static str>, BackendError> {
    let failed = |error: laravel::Error| BackendError::new(error.to_string());
    if let Some(why) = unwired().await.map_err(failed)? {
        // Nothing asks, so nobody still sees an old entry.
        return Ok(on.then_some(why));
    }
    let Some(cache) = optional::<MaintenanceCache>().await.map_err(failed)? else {
        return Ok(on.then_some(NO_HTTP));
    };
    let shown = cache.store().load().await?.get(scope).is_some();
    Ok((shown != on).then_some(OTHER_TABLE))
}

/// Shown when tenancy is switched off.
const OFF: &str = "Tenancy is off, so the web and api routes answer 404 to everybody. \
     Set TENANCY_PRO_ENABLED=true.";

/// Shown when nothing asks about maintenance.
const NO_HTTP: &str = "No tenancy runs in front of the application's routes, so \
     nothing asks about maintenance. Add this line in with_providers: \
     providers.add(TenancyServiceProvider::new().with_http(resolver, tenancy)); or, when your \
     routes run InitializeTenancy themselves, register the cache they use in with_services: \
     app.instance(maintenance_cache.clone());";

/// Shown when the request path reads entries from another place.
const OTHER_TABLE: &str = "The application's requests read maintenance from another \
     place than this change was written to. Use the connection of the central tables, or give the \
     application this cache in with_services: app.instance(MaintenanceCache::with_default_ttl(\
     Arc::new(SqlMaintenanceStore::new(\"<central connection>\"))));";
