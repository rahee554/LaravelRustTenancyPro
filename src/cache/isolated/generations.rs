//! The generation of a space, and the keys of its values.

use laravel::cache::Store as _;

use super::keys::Space;
use super::{Backing, IsolatedStore};
use crate::cache::GENERATION_TTL;
use crate::cache::generation::{fresh, is_valid};

impl IsolatedStore {
    /// The space's generation, or `None` when it has none yet: then it has no values either.
    pub(super) async fn generation(&self, space: &Space) -> laravel::Result<Option<String>> {
        let key = self.keys.generation(space);
        let found = match &self.backing {
            Backing::Database(store) => store.generation(&key).await?,
            _ => on!(self, store => store.get(&key))?,
        };
        Ok(found.filter(|token| is_valid(token)))
    }

    /// The space's generation, made now when it has none. Of two callers that make one at the same
    /// time, both use the one that was stored.
    pub(super) async fn generation_or_new(&self, space: &Space) -> laravel::Result<String> {
        let key = self.keys.generation(space);
        for _ in 0..5 {
            if let Some(token) = self.generation(space).await? {
                return Ok(token);
            }
            let token = fresh();
            let stored = match &self.backing {
                Backing::Database(store) => store.add_generation(&key, &token).await?,
                _ => on!(self, store => store.add(&key, token.clone(), GENERATION_TTL))?,
            };
            if stored {
                return Ok(token);
            }
            // Someone else's token, read in the next turn, or junk that no caller of this store
            // wrote. Junk is removed only as long as it is junk for this reader too.
            if self.generation(space).await?.is_none() {
                self.set_generation(&key).await?;
            }
        }
        Err(laravel::Error::msg(
            "the tenant cache store could not settle on a generation",
        ))
    }

    pub(super) async fn set_generation(&self, key: &str) -> laravel::Result<()> {
        match &self.backing {
            Backing::Database(store) => store.set_generation(key, &fresh()).await,
            _ => on!(self, store => store.put(key, fresh(), GENERATION_TTL)),
        }
    }

    /// The key to write a value under.
    pub(super) async fn new_key(&self, key: &str) -> laravel::Result<String> {
        let name = self.keys.name(key)?;
        let space = self.space([name].into_iter())?;
        let generation = self.generation_or_new(&space).await?;
        Ok(self.keys.value(&space, &generation, name))
    }

    /// The key a value would be under, or `None` when the space has no values.
    pub(super) async fn old_key(&self, key: &str) -> laravel::Result<Option<String>> {
        let name = self.keys.name(key)?;
        let space = self.space([name].into_iter())?;
        let generation = self.generation(&space).await?;
        Ok(generation.map(|generation| self.keys.value(&space, &generation, name)))
    }
}
