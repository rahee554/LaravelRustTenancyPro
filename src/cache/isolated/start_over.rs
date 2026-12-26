//! A new tenant starts with nothing cached, also when an earlier tenant had its id.
//!
//! Keys are made from the tenant's id, so without this a tenant that was dropped and created again
//! would read the entries of the one before. `ops::admin::create_tenant` calls [`start_over`]
//! before the tenant can serve, and fails when a store cannot be reached.

use std::collections::{BTreeMap, BTreeSet};

use laravel::config::Config;
use laravel::config::cache::StoreConfig;
use laravel::db;

use super::keys::Space;
use super::setup::{self, CENTRAL_STORE, Kind};
use super::{Backing, IsolatedStore};
use crate::cache::{CacheError, RepositoryBackend, TenantCache};
use crate::maintenance::no_table;
use crate::request_path::central_name;
use crate::tenant::TenantId;

impl IsolatedStore {
    /// Gives `id` a generation that no tenant had, and removes what is stored for the id.
    pub(super) async fn start_over(&self, id: &TenantId) -> laravel::Result<()> {
        let space = Space::Tenant(id.clone());
        let generation = self.keys.generation(&space);
        // First: from here on nothing reads the old values, whatever happens to the rest.
        self.set_generation(&generation).await?;
        let start = self.keys.start(&space);
        on!(self, store => store.forget_space(&start, &generation))
    }
}

/// Ends every cache entry an earlier tenant with this id left: in the `tenant` store, and what a
/// [`TenantCache`] wrote to the stores named by [`shared_stores`].
pub(crate) async fn start_over(id: &TenantId) -> laravel::Result<()> {
    let config = laravel::config();
    if setup::in_use(&config) {
        let memory = laravel::resolve::<super::Memory>().await?;
        let store = setup::open(&config, Kind::Tenant, &memory)?;
        store.start_over(id).await?;
    }
    for (name, table) in shared_stores(&config) {
        let backend = RepositoryBackend::new(laravel::cache::store(&name)?);
        let own = TenantCache::for_id(&backend, id);
        let cleared = match &table {
            // Outside a tenant there is no default connection to fall back to.
            Some(_) => db::using_connection(central_name().await?, own.clear()).await,
            None => own.clear().await,
        };
        match (cleared, &table) {
            (Err(CacheError::Backend(error)), Some(table)) if no_table(&error, table) => {}
            (cleared, _) => cleared.map_err(|error| {
                laravel::Error::msg(format!("the cache store `{name}` failed: {error}"))
            })?,
        }
    }
    Ok(())
}

/// The stores that tenants share and a [`TenantCache`] may be over: the default one, the ones of
/// the `tenant` store, and those of `TENANCY_PRO_TENANT_CACHE_STORES`.
///
/// A `database` store without a connection of its own comes with its table: for a tenant's code it
/// is in the tenant's own database, which is new, and the central one need not have the table.
pub(super) fn shared_stores(config: &Config) -> BTreeMap<String, Option<String>> {
    let cache = &config.cache;
    let mut open = vec![cache.default.clone()];
    open.extend(setup::listed(config).iter().cloned());
    if setup::in_use(config) {
        open.push(CENTRAL_STORE.to_owned());
        open.extend(setup::backend(config).map(str::to_owned));
    }
    let (mut seen, mut shared) = (BTreeSet::new(), BTreeMap::new());
    while let Some(name) = open.pop() {
        let Some(store) = cache.stores.get(&name) else {
            continue; // an unknown name is refused at boot, or by the framework itself
        };
        if !seen.insert(name.clone()) {
            continue;
        }
        match store {
            // Each of its stores can be the one that answers later.
            StoreConfig::Failover(failover) => open.extend(failover.stores.iter().cloned()),
            StoreConfig::Discard => {}
            StoreConfig::Database(own) if own.connection.is_none() => {
                shared.insert(name, Some(own.table.clone()));
            }
            _ if setup::kind_of(store) == Some(Kind::Tenant) => {}
            _ => {
                shared.insert(name, None);
            }
        }
    }
    shared
}
