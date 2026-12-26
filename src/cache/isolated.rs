//! The tenant-aware cache store: `CACHE_STORE=tenant`.
//!
//! The framework's helpers, locks, rate limits, `Throttle`, sign-in throttling and password resets
//! all use the default cache store. This store finds the tenant of the running code and keeps its
//! entries under keys of its own ([`keys`]), so none of that code has to know about tenants.
//!
//! - **Outside a tenant** every call is refused. Central code names the store `central`, or runs
//!   in [`in_central_cache`]. There is no shared key to fall back to.
//! - **One call, one tenant.** The tenant is read once, at the start of a call. A tenant switch
//!   while the call waits changes nothing.
//! - **A held lock stays in its tenant.** Taking a lock also records which space it is in, under
//!   its random owner token. Releasing or refreshing it follows that record, whatever tenant the
//!   caller is in by then. The queue needs this too: it releases a unique job's lock outside every
//!   tenant (`laravel-rust-queue-0.5.0/src/queue/payload.rs:252`, `queue/worker.rs:337`).
//! - **Clearing** (`flush`) replaces the space's generation, as [`TenantCache`](super::TenantCache)
//!   does. No other tenant's entry and no central one is touched. Locks stay held, as the
//!   framework's `Store::flush` asks. Cleared entries stay unreadable in the store until their own
//!   time runs out.
//!
//! The framework gives no access to its database and Redis stores below `Repository`, which has no
//! `compare_and_swap` and cannot take a lock for a given owner
//! (`laravel-rust-cache-0.5.0/src/cache/repository.rs`), so [`database`] and [`redis`] are stores
//! of this crate that use the same tables and commands.

/// Awaits one call on whichever store is behind `$self`.
macro_rules! on {
    ($self:expr, $store:ident => $call:expr) => {
        match &$self.backing {
            Backing::Memory($store) => $call.await,
            Backing::Database($store) => $call.await,
            #[cfg(feature = "redis")]
            Backing::Redis($store) => $call.await,
        }
    };
}

mod database;
mod generations;
mod keys;
mod locks;
mod memory;
#[cfg(feature = "redis")]
mod redis;
mod setup;
mod space;
mod start_over;

use std::time::Duration;

use laravel::cache::Store;

use self::keys::{Keys, Space};
use self::memory::Memory;
use self::setup::Kind;
use super::GENERATION_TTL;

pub use self::setup::{CENTRAL_STORE, TENANT_STORE, configure};
pub(crate) use self::setup::{boot_problems, build_default, register};
pub use self::space::{CentralCache, in_central_cache};
pub(crate) use self::start_over::start_over;

/// Where the entries really are.
enum Backing {
    Memory(Memory),
    Database(database::DatabaseStore),
    #[cfg(feature = "redis")]
    Redis(redis::RedisStore),
}

/// The store behind `cache::store("tenant")` and `cache::store("central")`. The provider registers
/// both; choose what they are kept in with `TENANCY_PRO_CACHE_BACKEND`.
pub struct IsolatedStore {
    kind: Kind,
    keys: Keys,
    backing: Backing,
    worker_keys: bool,
}

impl std::fmt::Debug for IsolatedStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IsolatedStore")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// The keys a queue worker uses outside every tenant, always in the default store: its restart and
/// pause signals (`laravel-rust-queue-0.5.0/src/queue/commands/control.rs:18-27`), and the error
/// count of a job with `max_errors`, by the job's unique id (`queue/worker.rs:490-497`).
fn is_worker_key(name: &str) -> bool {
    matches!(name, "laravel:queue-restart" | "laravel:queues-paused")
        || name.starts_with("laravel:queue-paused:")
        || name.starts_with("laravel:job-errors:")
        || name.starts_with("laravel:job-running:")
}

impl IsolatedStore {
    fn space<'n>(&self, mut names: impl Iterator<Item = &'n str>) -> laravel::Result<Space> {
        match self.kind {
            Kind::Central => Ok(Space::Central),
            Kind::Tenant => space::here(self.worker_keys && names.all(is_worker_key)),
        }
    }
}

/// A stored value never outlives its generation, or a long-lived one would be kept for nothing.
fn capped(ttl: Duration) -> Duration {
    ttl.min(GENERATION_TTL)
}

impl Store for IsolatedStore {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        match self.old_key(key).await? {
            Some(key) => on!(self, store => store.get(&key)),
            None => Ok(None),
        }
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        let key = self.new_key(key).await?;
        on!(self, store => store.put(&key, value, capped(ttl)))
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        let key = self.new_key(key).await?;
        on!(self, store => store.add(&key, value, capped(ttl)))
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        match self.old_key(key).await? {
            Some(key) => on!(self, store => store.increment(&key, by)),
            None => Ok(None),
        }
    }

    async fn increment_or_add(&self, key: &str, by: i64, ttl: Duration) -> laravel::Result<i64> {
        let key = self.new_key(key).await?;
        on!(self, store => store.increment_or_add(&key, by, capped(ttl)))
    }

    async fn compare_and_swap(
        &self,
        key: &str,
        current: Option<&str>,
        new: String,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        let key = self.new_key(key).await?;
        on!(self, store => store.compare_and_swap(&key, current, new, capped(ttl)))
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        match self.old_key(key).await? {
            Some(key) => on!(self, store => store.forget(&key)),
            None => Ok(false),
        }
    }

    async fn touch(&self, key: &str, ttl: Duration) -> laravel::Result<bool> {
        match self.old_key(key).await? {
            Some(key) => on!(self, store => store.touch(&key, capped(ttl))),
            None => Ok(false),
        }
    }

    async fn many(&self, keys: &[String]) -> laravel::Result<Vec<Option<String>>> {
        let names: Vec<&str> = keys
            .iter()
            .map(|key| self.keys.name(key))
            .collect::<laravel::Result<_>>()?;
        let space = self.space(names.iter().copied())?;
        let Some(generation) = self.generation(&space).await? else {
            return Ok(vec![None; keys.len()]);
        };
        let keys: Vec<String> = names
            .iter()
            .map(|name| self.keys.value(&space, &generation, name))
            .collect();
        on!(self, store => store.many(&keys))
    }

    async fn put_many(&self, values: Vec<(String, String)>, ttl: Duration) -> laravel::Result<()> {
        let names: Vec<&str> = values
            .iter()
            .map(|(key, _)| self.keys.name(key))
            .collect::<laravel::Result<_>>()?;
        let space = self.space(names.iter().copied())?;
        let generation = self.generation_or_new(&space).await?;
        let keys: Vec<String> = names
            .iter()
            .map(|name| self.keys.value(&space, &generation, name))
            .collect();
        let values: Vec<(String, String)> = keys
            .into_iter()
            .zip(values.into_iter().map(|(_, value)| value))
            .collect();
        on!(self, store => store.put_many(values, capped(ttl)))
    }

    /// Clears the caller's own space, and nothing outside it. Refused outside a tenant.
    async fn flush(&self) -> laravel::Result<()> {
        let space = match self.kind {
            Kind::Central => Space::Central,
            Kind::Tenant => space::here(false)?,
        };
        self.set_generation(&self.keys.generation(&space)).await
    }

    /// Removes what has expired, for every tenant. It reads and tells nothing, so `cache:prune`
    /// may run it outside a tenant.
    async fn prune(&self) -> laravel::Result<bool> {
        on!(self, store => store.prune())
    }

    async fn acquire_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        self.take(name, owner, ttl).await
    }

    async fn release_lock(&self, name: &str, owner: &str) -> laravel::Result<bool> {
        self.give_back(name, owner).await
    }

    async fn force_release_lock(&self, name: &str) -> laravel::Result<()> {
        let name = self.keys.name(name)?;
        let key = self.keys.lock(&self.space([name].into_iter())?, name);
        on!(self, store => store.force_release_lock(&key))
    }

    async fn refresh_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        self.extend(name, owner, ttl).await
    }

    async fn lock_owner(&self, name: &str) -> laravel::Result<Option<String>> {
        let name = self.keys.name(name)?;
        let key = self.keys.lock(&self.space([name].into_iter())?, name);
        on!(self, store => store.lock_owner(&key))
    }
}

#[cfg(test)]
mod tests;
