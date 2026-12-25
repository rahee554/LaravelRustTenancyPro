//! The two stores, their driver, and what the application may keep them in.

use laravel::cache::StoreDefinition;
use laravel::config::cache::{DatabaseStore as DatabaseSettings, StoreConfig};
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};

use super::keys::{Keys, MAX_PREFIX};
use super::{Backing, IsolatedStore, Memory, database};

/// The driver of the tenant-aware store.
pub const TENANT_DRIVER: &str = "tenancy";

/// The driver of the central store, which keeps its entries in the same place.
pub const CENTRAL_DRIVER: &str = "tenancy-central";

/// The name of the tenant-aware store: `CACHE_STORE=tenant` makes it the default.
pub const TENANT_STORE: &str = "tenant";

/// The name of the store for central code: `cache::store("central")`.
pub const CENTRAL_STORE: &str = "central";

/// Names the framework store that both keep their entries in.
pub(super) const BACKEND: &str = "TENANCY_PRO_CACHE_BACKEND";

/// Lets queue workers keep their own few keys with the central entries.
pub(super) const WORKER_KEYS: &str = "TENANCY_PRO_CACHE_WORKER_KEYS";

/// Other stores that the application gives to a `TenantCache`, separated by commas.
const TENANT_CACHE_STORES: &str = "TENANCY_PRO_TENANT_CACHE_STORES";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Tenant,
    Central,
}

/// The variables, kept in the application's configuration.
#[derive(Clone, Debug, Default)]
struct Settings {
    backend: Option<String>,
    worker_keys: bool,
    tenant_caches: Vec<String>,
}

/// Adds the stores `tenant` and `central`. [`TenancyServiceProvider`](crate::TenancyServiceProvider)
/// calls this before the application's own config. Call it again in `with_config` when the
/// application replaces the whole `config.cache` section; it does not start otherwise. Neither
/// store is used until the application names it.
pub fn configure(config: &mut Config, env: &Env) {
    config.set(Settings {
        backend: env.get(BACKEND),
        worker_keys: env.get(WORKER_KEYS).unwrap_or(false),
        tenant_caches: env
            .get::<String>(TENANT_CACHE_STORES)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect(),
    });
    for (name, driver) in [
        (TENANT_STORE, TENANT_DRIVER),
        (CENTRAL_STORE, CENTRAL_DRIVER),
    ] {
        let stores = &mut config.cache.stores;
        stores
            .entry(name.to_owned())
            .or_insert_with(|| StoreConfig::custom(driver).into());
    }
}

/// Registers the drivers.
pub(crate) fn register(app: &mut Registrar) {
    app.instance(Memory::default());
    for (driver, kind) in [
        (TENANT_DRIVER, Kind::Tenant),
        (CENTRAL_DRIVER, Kind::Central),
    ] {
        app.cache()
            .extend(driver, move |app, _: StoreDefinition| build(app, kind));
    }
}

async fn build(app: Container, kind: Kind) -> laravel::Result<IsolatedStore> {
    let memory = app.resolve::<Memory>().await?;
    open(app.config(), kind, &memory)
}

/// The store as the configuration describes it.
pub(super) fn open(config: &Config, kind: Kind, memory: &Memory) -> laravel::Result<IsolatedStore> {
    let settings = config.get::<Settings>().cloned().unwrap_or_default();
    let plan = plan(config, settings.backend.as_deref()).map_err(laravel::Error::msg)?;
    let backing = match plan {
        Plan::Memory => Backing::Memory(memory.clone()),
        Plan::Database(settings) => Backing::Database(database::DatabaseStore::new(settings)),
        #[cfg(feature = "redis")]
        Plan::Redis(settings) => Backing::Redis(super::redis::RedisStore::new(settings)),
    };
    Ok(IsolatedStore {
        kind,
        keys: Keys(config.cache.prefix.clone()),
        backing,
        worker_keys: settings.worker_keys,
    })
}

/// What the entries are kept in, checked.
#[derive(Debug)]
enum Plan {
    Memory,
    Database(DatabaseSettings),
    #[cfg(feature = "redis")]
    Redis(laravel::config::cache::RedisStore),
}

fn plan(config: &Config, backend: Option<&str>) -> Result<Plan, String> {
    let prefix = config.cache.prefix.len();
    if prefix > MAX_PREFIX {
        return Err(format!(
            "CACHE_PREFIX has {prefix} bytes; the tenant cache store allows {MAX_PREFIX}"
        ));
    }
    let name = backend.ok_or_else(|| {
        format!("the tenant cache store needs {BACKEND}: `memory`, `database` or `redis`")
    })?;
    let refuse = |why: &str| Err(format!("{BACKEND}=`{name}` is refused: {why}"));
    match config.cache.stores.get(name) {
        None => refuse("no cache store has that name"),
        Some(StoreConfig::Memory) => Ok(Plan::Memory),
        Some(StoreConfig::Database(store)) => database_plan(config, store).or_else(|e| refuse(&e)),
        #[cfg(feature = "redis")]
        Some(StoreConfig::Redis(store)) => {
            for connection in [&store.connection, &store.lock_connection] {
                if !config.redis.connections.contains_key(connection) {
                    return refuse(&format!(
                        "the Redis connection `{connection}` is not defined"
                    ));
                }
            }
            Ok(Plan::Redis(store.clone()))
        }
        #[cfg(not(feature = "redis"))]
        Some(StoreConfig::Redis(_)) => {
            refuse("it needs the `redis` feature of laravel-rust-tenancy-pro")
        }
        Some(StoreConfig::Discard) => refuse("the `discard` driver keeps no locks or rate limits"),
        Some(StoreConfig::Failover(_)) => {
            refuse("a `failover` store can bring cleared entries back; name one store")
        }
        Some(other) => refuse(&format!(
            "the driver `{}` is not supported, only `memory`, `database` and `redis`",
            other.driver()
        )),
    }
}

/// One database for all entries. Without a connection of its own the framework's store uses
/// whichever is the default, which is a different one in each tenant; here it is the central one.
fn database_plan(config: &Config, store: &DatabaseSettings) -> Result<Plan, String> {
    let central = &config.database.default;
    let connection = store.connection.as_ref().unwrap_or(central);
    let locks = store.lock_connection.as_ref().unwrap_or(connection);
    for name in [connection, locks] {
        if name.contains("tenant:") || !config.database.connections.contains_key(name) {
            return Err(format!(
                "`{name}` is not a central database connection; set DB_CACHE_CONNECTION"
            ));
        }
    }
    for table in [&store.table, &store.lock_table] {
        let part =
            |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !table.split('.').all(part) {
            return Err(format!("`{table}` is not a table name"));
        }
    }
    let mut own = store.clone();
    own.connection = Some(connection.clone());
    own.lock_connection = Some(locks.clone());
    Ok(Plan::Database(own))
}

/// Builds the default store now when it is the tenant's. The framework builds a store in a task of
/// its own on first use, and a tenant switch during that wait would not be seen by the store.
pub(crate) async fn build_default(config: &Config) -> laravel::Result<()> {
    let cache = &config.cache;
    if cache.stores.get(&cache.default).and_then(kind_of) == Some(Kind::Tenant) {
        // No tenant is running, so the built store refuses this before it reads anything.
        let _ = laravel::cache::manager().default_store()?.has("boot").await;
    }
    Ok(())
}

pub(super) fn backend(config: &Config) -> Option<&str> {
    config.get::<Settings>()?.backend.as_deref()
}

/// The stores of [`TENANT_CACHE_STORES`].
pub(super) fn listed(config: &Config) -> &[String] {
    config
        .get::<Settings>()
        .map_or(&[], |settings| settings.tenant_caches.as_slice())
}

/// Whether the application uses the `tenant` store, as the default one or by its name.
pub(super) fn in_use(config: &Config) -> bool {
    let cache = &config.cache;
    backend(config).is_some() || cache.stores.get(&cache.default).and_then(kind_of).is_some()
}

pub(super) fn kind_of(store: &StoreConfig) -> Option<Kind> {
    let StoreConfig::Custom(custom) = store else {
        return None;
    };
    match custom.driver.to_ascii_lowercase().as_str() {
        TENANT_DRIVER => Some(Kind::Tenant),
        CENTRAL_DRIVER => Some(Kind::Central),
        _ => None,
    }
}

/// Why the application must not start. Empty for an application that uses neither store.
pub(crate) fn boot_problems(config: &Config) -> Vec<String> {
    let cache = &config.cache;
    let backend = backend(config);
    let mut problems = Vec::new();
    for name in listed(config) {
        if !cache.stores.contains_key(name) {
            problems.push(format!(
                "{TENANT_CACHE_STORES} names `{name}`, and no cache store has that name"
            ));
        }
    }
    // A refusal outside a tenant would make a failover store go on to its next, shared store.
    for (name, store) in &cache.stores {
        if let StoreConfig::Failover(failover) = store {
            let ours = |s: &&String| cache.stores.get(*s).and_then(kind_of).is_some();
            if let Some(inner) = failover.stores.iter().find(ours) {
                problems.push(format!(
                    "the failover cache store `{name}` lists `{inner}`: outside a tenant it would \
                     fall through to a store that tenants share"
                ));
            }
        }
    }
    let default = cache.stores.get(&cache.default).and_then(kind_of);
    if default == Some(Kind::Central) {
        problems.push(format!(
            "CACHE_STORE=`{}` is the central store, which tenants would share; use \
             `{TENANT_STORE}`",
            cache.default
        ));
    }
    if default.is_some() || backend.is_some() {
        problems.extend(plan(config, backend).err());
    }
    problems
}
