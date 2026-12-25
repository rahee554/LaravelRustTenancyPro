//! Locks, and the record of the space each held lock is in.

use std::time::Duration;

use laravel::cache::Store as _;

use super::keys::Space;
use super::setup::Kind;
use super::{Backing, IsolatedStore};

/// A lock's owner record outlives the lock by this much, so it is never the first to go.
const RECORD_MARGIN: Duration = Duration::from_secs(5);

impl IsolatedStore {
    /// The space recorded for a lock that `owner` holds.
    async fn recorded(&self, record: &str) -> laravel::Result<Option<Space>> {
        if self.kind == Kind::Central {
            return Ok(Some(Space::Central));
        }
        let label = on!(self, store => store.lock_owner(record))?;
        Ok(label.as_deref().and_then(Space::from_label))
    }

    async fn record(&self, record: &str, space: &Space, ttl: Duration) -> laravel::Result<()> {
        if self.kind == Kind::Central {
            return Ok(());
        }
        let (label, ttl) = (space.label(), ttl.saturating_add(RECORD_MARGIN));
        if !on!(self, store => store.acquire_lock(record, &label, ttl))? {
            on!(self, store => store.refresh_lock(record, &label, ttl))?;
        }
        Ok(())
    }

    /// Where the lock that `owner` holds is, to release or refresh it. `None` when there is no
    /// record and no tenant: then this owner holds no lock.
    async fn held_in(&self, name: &str, record: &str) -> laravel::Result<Option<Space>> {
        // Read before the first wait: the caller's tenant may be another one after it.
        let current = self.space([name].into_iter()).ok();
        Ok(self.recorded(record).await?.or(current))
    }

    pub(super) async fn take(
        &self,
        name: &str,
        owner: &str,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        let name = self.keys.name(name)?;
        let record = self.keys.owner(name, owner);
        // Read before the first wait: the caller's tenant may be another one after it.
        let current = self.space([name].into_iter());
        // An owner that holds this lock already stays in the tenant where it took it.
        let space = match self.recorded(&record).await? {
            Some(space) => space,
            None => current?,
        };
        let key = self.keys.lock(&space, name);
        if !on!(self, store => store.acquire_lock(&key, owner, ttl))? {
            return Ok(false);
        }
        if let Err(error) = self.record(&record, &space, ttl).await {
            // Best effort: without this the lock ends with its own time.
            let _ = on!(self, store => store.release_lock(&key, owner));
            return Err(error);
        }
        Ok(true)
    }

    pub(super) async fn give_back(&self, name: &str, owner: &str) -> laravel::Result<bool> {
        let name = self.keys.name(name)?;
        let record = self.keys.owner(name, owner);
        let Some(space) = self.held_in(name, &record).await? else {
            return Ok(false);
        };
        let key = self.keys.lock(&space, name);
        let released = on!(self, store => store.release_lock(&key, owner))?;
        if self.kind == Kind::Tenant {
            on!(self, store => store.release_lock(&record, &space.label()))?;
        }
        Ok(released)
    }

    pub(super) async fn extend(
        &self,
        name: &str,
        owner: &str,
        ttl: Duration,
    ) -> laravel::Result<bool> {
        let name = self.keys.name(name)?;
        let record = self.keys.owner(name, owner);
        let Some(space) = self.held_in(name, &record).await? else {
            return Ok(false);
        };
        let key = self.keys.lock(&space, name);
        let refreshed = on!(self, store => store.refresh_lock(&key, owner, ttl))?;
        if refreshed {
            self.record(&record, &space, ttl).await?;
        }
        Ok(refreshed)
    }
}
