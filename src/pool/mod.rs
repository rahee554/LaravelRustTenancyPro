//! Tenant pool budget: which tenant connections are registered, and how many may be (spec section 8).
//!
//! Every tenant gets one named connection, [`tenant_connection_name`], whose pool opens at most
//! [`PoolLimits::max_connections`] physical connections. The budget admits a new tenant pool only
//! while both limits hold:
//!
//! - open pools <= `TENANCY_PRO_MAX_ACTIVE_POOLS`
//! - open pools * `TENANCY_PRO_POOL_MAX_CONNECTIONS` <= `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS`
//!
//! (env names as read by `src/config.rs`). A pool counts against the budget from registration to
//! eviction, whether or not its physical connections are open. The bound covers registered pools
//! only: an evicted pool that still has checked-out connections may keep them open until they are
//! returned, so the physical total can briefly exceed the budget. The same holds when the framework
//! replaces a registered pool after a lost connection.
//!
//! **Credential rotation.** A pool is reused only while the tenant's database settings equal the
//! ones it was registered with. `acquire` replaces an idle pool whose settings changed. While the pool
//! is leased, a changed login alone is registered over the same name (no request waits) and any
//! other change is refused (`SettingsChanged`, retry later); [`PoolBudget::evict`] drops an idle pool
//! explicitly, and its `false` return means the pool is leased and the caller must retry later.
//!
//! A record that was read before the one the pool was registered with, such as one still cached for
//! another host, does not bring its old login back: its request is served on the open pool. The order
//! is a counter in this process, noted around each read of a record. Two reads that overlap have no
//! order; there the record used last wins, until a later read.
//!
//! **Moved tenants.** A record that names another engine, server or database than the newest one is
//! admitted only when its read began after every read that saw the newest one had ended. Any other is
//! refused (`SettingsChanged`), with the pool in use, idle or evicted, so once a process has read a
//! tenant's new place, a record cached for another host can never open the old one again. A newer
//! place that has to wait for the old pool's leases counts as read: the old pool gets no new lease.
//! Two reads that overlap have no order, so the place stays and the caller reads again. The memory is
//! bounded (100,000 tenants). When it is full it forgets the half that was read longest ago and keeps
//! one time for all of them; a forgotten tenant is admitted only with a record read after that time.
//! The shared database (ADR-0014) is a place as well, although it has no pool here.
//! `InitializeTenancy` drops a record refused for its age from the registry cache, so one request
//! gets the 503 and the next one reads the new record. A process that has not read the new record
//! yet cannot know: until its cached record ends (`TENANCY_PRO_CACHE_TTL`) it uses the old place.
//!
//! **Engine change.** The engine stored with a tenant is one of those settings: once it changed, an
//! idle pool is replaced by one on the new engine and a leased one gives `SettingsChanged`. A caller
//! whose engine is not the stored one never gets a pool ([`PoolError::EngineMismatch`]).
//!
//! **Pinned servers.** A tenant on a registered server brings what its connection is pinned to
//! ([`ConnectionSink::pin`]). It is part of what a pool must match, so a pool that was opened before
//! the server was registered, or before another identity was trusted, is replaced before its next use.
//! Each registration carries one check that runs before its first use (`check.rs`): the server's
//! identity and the tenant's mark ([`crate::identity`]).
//!
//! **Leases.** [`PoolBudget::acquire`] returns a [`PoolLease`] that the caller keeps for the
//! whole request. A pool with at least one lease is never evicted. When the budget is full, the
//! least recently used pool without a lease is evicted; if every pool is leased, `acquire` fails
//! with [`PoolError::Exhausted`] instead of taking a pool away from running work. A lease covers only the handler future: work spawned with `tokio::spawn`, or a response body read after the handler returns, holds no lease and may find its pool evicted or replaced. `tenancy::spawn` and `tenancy::stream` (feature `laravel`) keep the lease for such work.
//!
//! **Registration.** The budget does not talk to the framework. It calls a [`ConnectionSink`] to
//! register and unregister connections, while it holds its lock, so a registration can never be
//! undone by an eviction of the same name that was decided earlier. Sink calls must therefore be
//! quick, must not block on I/O, and must not call back into the budget. The framework's
//! `DatabaseManager::add_connection` / `remove_connection` qualify: both only swap an entry in a
//! map under a short `std` mutex and open nothing (`laravel-rust-database-0.5.0/src/db.rs:293`,
//! `:460`; database.md "Adding connections at runtime").
//!
//! Nothing here formats a tenant's credentials: the sink receives the [`Tenant`](crate::tenant::Tenant), whose password is
//! a [`Secret`](crate::Secret), and errors carry counts only.

mod budget;
#[cfg(feature = "laravel")]
mod check;
mod connection;
mod lease;
mod limits;
mod places;
mod read_time;

pub use budget::{PoolBudget, PoolError, PoolStats};
#[cfg(feature = "laravel")]
pub(crate) use check::PoolCheck;
#[cfg(feature = "laravel")]
pub(crate) use connection::connection_name_of;
pub use connection::{ConnectionEngine, ConnectionSink, UnknownEngine, tenant_connection_name};
pub use lease::PoolLease;
pub use limits::{PoolLimits, PoolLimitsError};
pub(crate) use read_time::ReadTime;

#[cfg(test)]
mod concurrency_tests;
#[cfg(test)]
mod engine_change_tests;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod exhaustive_tests;
#[cfg(test)]
mod failure_tests;
#[cfg(test)]
mod pin_tests;
#[cfg(test)]
pub(crate) mod tests;
