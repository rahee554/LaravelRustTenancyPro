//! Tenant-namespaced cache keys and tenant-only cache clearing (ISO-CACHE-001).
//!
//! The framework's cache is one global store. Its `Store` trait has no call that lists or deletes
//! keys by prefix, and `flush` empties every prefix
//! (`laravel-rust-cache-0.5.0/src/cache/store.rs:68`; `repository.rs:616-626`). So the namespace is
//! built into the key, and clearing is done by generation.
//!
//! - **Namespace.** Every key a [`TenantCache`] touches is `tenant:<id>:g<generation>:<name>`.
//!   A tenant id is `[a-z0-9_-]`, 64 bytes at most (`tenant.rs`, `TenantId::new`), so it never
//!   holds `:` and the prefix cannot be forged by another tenant's id or key name. The
//!   generation is read from `tenant:<id>:gen` on every call.
//! - **Clearing.** [`TenantCache::clear`] replaces that tenant's generation with a fresh,
//!   never-used token. Every earlier key sits under an unknown token and cannot be read. No other
//!   tenant's generation and no central key is touched, and no key listing or global `flush` is
//!   used.
//! - **Never reused.** A missing generation (first use, expiry or eviction) is not generation 0.
//!   An absent key is filled with a fresh unique token stored with add-if-absent. A present value
//!   that is not a well-formed token (junk, or a non-string another process stored) is overwritten
//!   with `put`. Either way old entries can never come back. Losing the generation only costs a
//!   cache miss for that tenant. A token is never derived from an earlier one, so there is
//!   nothing to roll back to.
//! - **Expiry.** Entry TTLs are capped at [`MAX_TTL`]. The generation lives [`GENERATION_TTL`] from
//!   the moment it is written and is not refreshed; when it lapses the tenant starts a new
//!   namespace and the old entries stay hidden until their own TTL removes them.
//!
//! To make the framework's own calls tenant-aware (`laravel::cache`, locks, rate limits, password
//! resets), use the store `tenant` ([`IsolatedStore`]) instead of this type.
//!
//! There are no tenant locks or counters here. `laravel::cache::lock` and `increment` are global:
//! put the tenant id in the name when you call them for a tenant.
//!
//! Central (non-tenant) code must not use keys that start with `tenant:`. Values are strings;
//! callers encode them. The cache backend is a port ([`CacheBackend`]); the framework adapter
//! is behind the `laravel` feature.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use crate::scope::TenantScope;
use crate::tenant::TenantId;

mod generation;
#[cfg(feature = "laravel")]
mod isolated;
#[cfg(feature = "laravel")]
mod repository;

/// Longest time an entry may live. Longer requests are cut to this.
pub const MAX_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long a generation token lives before the tenant starts a new namespace.
pub const GENERATION_TTL: Duration = Duration::from_secs(400 * 24 * 60 * 60);
/// Longest key name accepted, in bytes. The namespace adds up to 106 bytes and the framework its
/// `CACHE_PREFIX`, while the framework's `database` store keeps keys in a `varchar(255)`: with that
/// store keep names under about 120 bytes, or the database refuses the write.
pub const MAX_KEY_LEN: usize = 200;

/// Why a cache call failed. `E` is the backend's own error type.
#[derive(Debug)]
#[non_exhaustive]
pub enum CacheError<E> {
    /// The key name is empty or longer than [`MAX_KEY_LEN`].
    InvalidKey,
    /// The backend failed.
    Backend(E),
}

impl<E: fmt::Display> fmt::Display for CacheError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey => write!(f, "cache key must be 1 to {MAX_KEY_LEN} bytes"),
            Self::Backend(err) => write!(f, "cache backend failed: {err}"),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for CacheError<E> {}

/// The cache operations tenancy needs. Keys arrive already namespaced.
pub trait CacheBackend: Send + Sync {
    /// The backend's own error type.
    type Error: fmt::Debug + fmt::Display + Send + Sync + 'static;

    /// The value of a key, or `None` when missing or expired.
    fn get(&self, key: &str) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send;

    /// Stores a value, replacing any earlier one.
    fn put(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Reads a generation token. A backend whose typed read can fail on a value that is present
    /// but not a string must return `Some(generation::INVALID)` for it instead of an error, so
    /// the bad value is replaced rather than failing every call for the tenant. Other failures
    /// stay errors. The default is [`get`](Self::get).
    fn get_generation(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send {
        self.get(key)
    }

    /// Removes a key and says whether it had a live value.
    fn forget(&self, key: &str) -> impl Future<Output = Result<bool, Self::Error>> + Send;

    /// Stores a value only when the key has none, and says whether it was stored. Atomic.
    fn add(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
}

/// One tenant's view of a shared cache.
pub struct TenantCache<'a, B: CacheBackend> {
    backend: &'a B,
    tenant: &'a TenantId,
}

impl<B: CacheBackend> fmt::Debug for TenantCache<'_, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantCache")
            .field("tenant", &self.tenant)
            .finish_non_exhaustive()
    }
}

/// The key that holds a tenant's generation token.
fn generation_key(tenant: &TenantId) -> String {
    format!("tenant:{tenant}:gen")
}

fn check_name<E>(name: &str) -> Result<(), CacheError<E>> {
    if name.is_empty() || name.len() > MAX_KEY_LEN {
        return Err(CacheError::InvalidKey);
    }
    Ok(())
}

/// The namespaced key for `name` at `generation`.
fn namespaced_key(tenant: &TenantId, generation: &str, name: &str) -> String {
    format!("tenant:{tenant}:g{generation}:{name}")
}

impl<'a, B: CacheBackend> TenantCache<'a, B> {
    /// A cache scoped to the tenant `scope` belongs to. A scope exists only for a resolved,
    /// servable tenant, so a cache cannot be built for a missing or suspended one.
    pub fn new(backend: &'a B, scope: &'a TenantScope) -> Self {
        Self {
            backend,
            tenant: scope.tenant_id(),
        }
    }

    /// A cache for a bare id: a tenant that is being created has no scope yet, and neither have tests.
    #[cfg(any(test, feature = "laravel"))]
    pub(crate) fn for_id(backend: &'a B, tenant: &'a TenantId) -> Self {
        Self { backend, tenant }
    }

    /// The stored generation when it is a well-formed token. Never writes.
    async fn stored_generation(&self) -> Result<Option<String>, CacheError<B::Error>> {
        let found = self
            .backend
            .get_generation(&generation_key(self.tenant))
            .await
            .map_err(CacheError::Backend)?;
        Ok(found.filter(|token| generation::is_valid(token)))
    }

    /// The tenant's current generation, creating a fresh one when none is stored. A stored value
    /// that is not a well-formed token counts as missing and is replaced.
    ///
    /// The repair of a present bad value is a plain `put`, not compare-and-swap. Two callers that
    /// repair at once can each write a token and each use its own; the later write wins and the
    /// other caller's entries are orphaned. That costs a miss only. Every token is never-used, so
    /// no tenant can read another's entries.
    async fn generation(&self) -> Result<String, CacheError<B::Error>> {
        let gen_key = generation_key(self.tenant);
        let found = self
            .backend
            .get_generation(&gen_key)
            .await
            .map_err(CacheError::Backend)?;
        if let Some(token) = found.as_ref().filter(|t| generation::is_valid(t)) {
            return Ok(token.clone());
        }
        let token = generation::fresh();
        if found.is_some() {
            self.backend
                .put(&gen_key, token.clone(), GENERATION_TTL)
                .await
                .map_err(CacheError::Backend)?;
            return Ok(token);
        }
        let stored = self
            .backend
            .add(&gen_key, token.clone(), GENERATION_TTL)
            .await
            .map_err(CacheError::Backend)?;
        if stored {
            return Ok(token);
        }
        // Another caller created it first: use theirs. If it vanished again, our unstored token
        // is still never-used, so it only costs a miss.
        let winner = self
            .backend
            .get_generation(&gen_key)
            .await
            .map_err(CacheError::Backend)?;
        Ok(winner.filter(|w| generation::is_valid(w)).unwrap_or(token))
    }

    /// The namespaced key for a call that only removes data. With no stored generation there is
    /// nothing to remove, so it returns `None` and writes nothing.
    async fn existing_key(&self, name: &str) -> Result<Option<String>, CacheError<B::Error>> {
        check_name(name)?;
        let found = self.stored_generation().await?;
        Ok(found.map(|g| namespaced_key(self.tenant, &g, name)))
    }

    async fn key(&self, name: &str) -> Result<String, CacheError<B::Error>> {
        check_name(name)?;
        let generation = self.generation().await?;
        Ok(namespaced_key(self.tenant, &generation, name))
    }

    /// The tenant's value for `name`.
    pub async fn get(&self, name: &str) -> Result<Option<String>, CacheError<B::Error>> {
        let key = self.key(name).await?;
        self.backend.get(&key).await.map_err(CacheError::Backend)
    }

    /// Stores the tenant's value for `name`. `ttl` is cut to [`MAX_TTL`]; a zero `ttl` removes it.
    pub async fn put(
        &self,
        name: &str,
        value: String,
        ttl: Duration,
    ) -> Result<(), CacheError<B::Error>> {
        if ttl.is_zero() {
            self.forget(name).await?;
            return Ok(());
        }
        let key = self.key(name).await?;
        self.backend
            .put(&key, value, ttl.min(MAX_TTL))
            .await
            .map_err(CacheError::Backend)
    }

    /// Removes the tenant's value for `name`. It never creates a generation.
    pub async fn forget(&self, name: &str) -> Result<bool, CacheError<B::Error>> {
        match self.existing_key(name).await? {
            Some(key) => self.backend.forget(&key).await.map_err(CacheError::Backend),
            None => Ok(false),
        }
    }

    /// Clears this tenant's namespace only. It is the library primitive for the planned
    /// `tenant:cache-clear` command; no such command exists yet. Other tenants and central keys
    /// are untouched. The generation is replaced by a fresh, never-used token. Cleared entries are
    /// not deleted: they stay in the store, unreadable, until their own TTL runs out.
    pub async fn clear(&self) -> Result<(), CacheError<B::Error>> {
        self.backend
            .put(
                &generation_key(self.tenant),
                generation::fresh(),
                GENERATION_TTL,
            )
            .await
            .map_err(CacheError::Backend)
    }
}

#[cfg(feature = "laravel")]
pub use isolated::{
    CENTRAL_STORE, CentralCache, IsolatedStore, TENANT_STORE, configure, in_central_cache,
};
#[cfg(feature = "laravel")]
pub(crate) use isolated::{boot_problems, build_default, register, start_over};
#[cfg(feature = "laravel")]
pub use repository::RepositoryBackend;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;
