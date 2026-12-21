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
//! returned, so the physical total can briefly exceed the budget.
//!
//! **Credential rotation.** A pool is reused only while the tenant's database settings equal the
//! ones it was registered with. `acquire` replaces an idle pool whose settings changed and refuses
//! (`SettingsChanged`, retry later) while the old pool is leased; [`PoolBudget::evict`] drops an idle pool
//! explicitly, and its `false` return means the pool is leased and the caller must retry later.
//!
//! **Leases.** [`PoolBudget::acquire`] returns a [`PoolLease`] that the caller keeps for the
//! whole request. A pool with at least one lease is never evicted. When the budget is full, the
//! least recently used pool without a lease is evicted; if every pool is leased, `acquire` fails
//! with [`PoolError::Exhausted`] instead of taking a pool away from running work. A lease covers only the handler future: work spawned with `tokio::spawn`, or a response body read after the handler returns, holds no lease and may find its pool evicted or replaced.
//!
//! **Registration.** The budget does not talk to the framework. It calls a [`ConnectionSink`] to
//! register and unregister connections, while it holds its lock, so a registration can never be
//! undone by an eviction of the same name that was decided earlier. Sink calls must therefore be
//! quick, must not block on I/O, and must not call back into the budget. The framework's
//! `DatabaseManager::add_connection` / `remove_connection` qualify: both only swap an entry in a
//! map under a short `std` mutex and open nothing (`laravel-rust-database-0.3.0/src/db.rs:291`,
//! `:458`; database.md "Adding connections at runtime").
//!
//! Nothing here formats a tenant's credentials: the sink receives the [`Tenant`], whose password is
//! a [`Secret`](crate::Secret), and errors carry counts only.

mod budget;
mod connection;
mod lease;
mod limits;

pub use budget::{PoolBudget, PoolError, PoolStats};
#[cfg(feature = "laravel")]
pub(crate) use connection::connection_name_of;
pub use connection::{ConnectionEngine, ConnectionSink, tenant_connection_name};
pub use lease::PoolLease;
pub use limits::{PoolLimits, PoolLimitsError};

#[cfg(test)]
mod concurrency_tests;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod failure_tests;
#[cfg(test)]
pub(crate) mod tests;
