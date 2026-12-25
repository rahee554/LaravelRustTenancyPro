//! Memory behind the tenant-aware store: the framework's store, whose locks can also be ended for
//! one tenant. The framework's own has no way to list or remove the locks of a tenant.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use laravel::cache::{MemoryStore, Store};

/// The application's one memory store, which `tenant` and `central` share.
#[derive(Clone, Default)]
pub(super) struct Memory {
    entries: MemoryStore,
    /// How often each space was started over in this process, by the start of its keys. Only
    /// tenants created here are in it.
    rounds: Arc<Mutex<Vec<(String, u64)>>>,
}

impl Memory {
    /// Ends the locks of the space whose keys start with `space`: later calls use other names.
    /// Its values end with its generation.
    pub(super) async fn forget_space(&self, space: &str, _: &str) -> laravel::Result<()> {
        let mut rounds = self.rounds.lock().unwrap_or_else(PoisonError::into_inner);
        match rounds.iter_mut().find(|(known, _)| known == space) {
            Some((_, round)) => *round += 1,
            None => rounds.push((space.to_owned(), 1)),
        }
        Ok(())
    }

    /// The name a lock is really under. `#` is in no key of this store.
    fn lock(&self, name: &str) -> String {
        let rounds = self.rounds.lock().unwrap_or_else(PoisonError::into_inner);
        match rounds.iter().find(|(space, _)| name.starts_with(space)) {
            Some((_, round)) => format!("{name}#{round}"),
            None => name.to_owned(),
        }
    }
}

impl Store for Memory {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        self.entries.get(key).await
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        self.entries.put(key, value, ttl).await
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        self.entries.add(key, value, ttl).await
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        self.entries.increment(key, by).await
    }

    async fn increment_or_add(&self, key: &str, by: i64, ttl: Duration) -> laravel::Result<i64> {
        self.entries.increment_or_add(key, by, ttl).await
    }

    async fn compare_and_swap(
        &self,
        key: &str,
        current: Option<&str>,
        new: String,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        self.entries.compare_and_swap(key, current, new, ttl).await
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        self.entries.forget(key).await
    }

    async fn touch(&self, key: &str, ttl: Duration) -> laravel::Result<bool> {
        self.entries.touch(key, ttl).await
    }

    async fn many(&self, keys: &[String]) -> laravel::Result<Vec<Option<String>>> {
        self.entries.many(keys).await
    }

    async fn put_many(&self, values: Vec<(String, String)>, ttl: Duration) -> laravel::Result<()> {
        self.entries.put_many(values, ttl).await
    }

    /// Never called: the tenant-aware store clears by generation.
    async fn flush(&self) -> laravel::Result<()> {
        Err(laravel::Error::msg("the shared memory is not emptied"))
    }

    async fn prune(&self) -> laravel::Result<bool> {
        self.entries.prune().await
    }

    async fn acquire_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        self.entries
            .acquire_lock(&self.lock(name), owner, ttl)
            .await
    }

    async fn release_lock(&self, name: &str, owner: &str) -> laravel::Result<bool> {
        self.entries.release_lock(&self.lock(name), owner).await
    }

    async fn force_release_lock(&self, name: &str) -> laravel::Result<()> {
        self.entries.force_release_lock(&self.lock(name)).await
    }

    async fn refresh_lock(&self, name: &str, owner: &str, ttl: Duration) -> laravel::Result<bool> {
        self.entries
            .refresh_lock(&self.lock(name), owner, ttl)
            .await
    }

    async fn lock_owner(&self, name: &str) -> laravel::Result<Option<String>> {
        self.entries.lock_owner(&self.lock(name)).await
    }
}
