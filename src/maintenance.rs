//! Maintenance mode for one tenant, for every tenant, or for the central (landlord) application.
//!
//! Maintenance is not a [`TenantStatus`](crate::tenant::TenantStatus). A tenant keeps its status
//! (usually `active`) while it is in maintenance, and leaving maintenance gives it back unchanged.
//! A suspended tenant stays refused with the canonical 404 whether or not it is in maintenance.
//!
//! # Scopes
//!
//! - [`MaintenanceScope::Tenant`]: one tenant. Every address of it leads to its maintenance page.
//! - [`MaintenanceScope::AllTenants`]: every tenant. When a tenant has its own entry too, its own
//!   message and `Retry-After` are shown.
//! - [`MaintenanceScope::Central`]: the central application. This crate does not serve central
//!   routes; the application checks it with [`MaintenanceCache::is_central_in_maintenance`] or puts
//!   the `CentralMaintenance` middleware (feature `laravel`) on the routes it chooses.
//!
//! # Storage and cache
//!
//! Every scope is one row of the central `tenancy_maintenance` table (created by the central
//! `create_tenants_table` migration), read through a [`MaintenanceStore`]. The request path reads a
//! [`MaintenanceCache`]: the whole table as one [`MaintenanceSnapshot`], loaded once per time to
//! live ([`DEFAULT_MAINTENANCE_TTL`], 30 seconds) with concurrent misses sharing one load, the same
//! model as the [`TenantRegistry`](crate::registry::TenantRegistry).
//! [`MaintenanceCache::invalidate`] drops it in this process at once; other processes (the console
//! command runs in its own) see a change when their snapshot expires, so maintenance starts and
//! ends up to one TTL late there. `TenancyServiceProvider` registers the cache and puts the check in
//! front of the application by itself. A failed load is never cached and is answered fail closed: a
//! 503 for tenant requests, `true` from [`MaintenanceCache::is_central_in_maintenance`].
//!
//! # What is shown
//!
//! The 503 body is the operator's message or [`DEFAULT_MAINTENANCE_MESSAGE`]. A message is checked
//! when it is set ([`MaintenanceState::new`]): at most [`MAX_MESSAGE_CHARS`] characters, not blank,
//! no control characters. The crate never adds a tenant id, host or database name to it.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::tenant::{TenantError, TenantId};

mod cache;
mod snapshot;
#[cfg(feature = "laravel")]
mod sql;
mod store;

pub use cache::{DEFAULT_MAINTENANCE_TTL, MaintenanceCache};
pub use snapshot::MaintenanceSnapshot;
#[cfg(feature = "laravel")]
pub(crate) use sql::no_table;
#[cfg(feature = "laravel")]
pub use sql::{MAINTENANCE_TABLE, SqlMaintenanceStore};
pub use store::{MaintenanceStore, MemoryMaintenanceStore};

/// Longest maintenance message, in characters.
pub const MAX_MESSAGE_CHARS: usize = 500;
/// Largest `Retry-After` accepted, in seconds (one week).
pub const MAX_RETRY_AFTER_SECONDS: u64 = 604_800;
/// `Retry-After` sent when the operator gave none, in seconds.
pub const DEFAULT_RETRY_AFTER_SECONDS: u64 = 60;
/// Body of the maintenance 503 when the operator gave no message.
pub const DEFAULT_MAINTENANCE_MESSAGE: &str = "Service Unavailable: down for maintenance";

const ALL_KEY: &str = "all";
const CENTRAL_KEY: &str = "central";
const TENANT_PREFIX: &str = "tenant:";

/// What a maintenance entry covers.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MaintenanceScope {
    /// One tenant.
    Tenant(TenantId),
    /// Every tenant.
    AllTenants,
    /// The central (landlord) application.
    Central,
}

impl MaintenanceScope {
    /// The stored key: `tenant:<id>`, `all` or `central`. Tenant ids never contain `:`, so the
    /// three forms cannot collide.
    pub fn key(&self) -> String {
        match self {
            Self::Tenant(id) => format!("{TENANT_PREFIX}{}", id.as_str()),
            Self::AllTenants => ALL_KEY.to_owned(),
            Self::Central => CENTRAL_KEY.to_owned(),
        }
    }

    /// Parses a stored key. Anything but the three exact forms is refused.
    pub fn from_key(key: &str) -> Result<Self, MaintenanceError> {
        match key {
            ALL_KEY => Ok(Self::AllTenants),
            CENTRAL_KEY => Ok(Self::Central),
            other => match other.strip_prefix(TENANT_PREFIX) {
                Some(id) => Ok(Self::Tenant(TenantId::new(id)?)),
                None => Err(MaintenanceError::InvalidScope),
            },
        }
    }
}

impl fmt::Display for MaintenanceScope {
    /// For the console: `tenant acme`, `all tenants`, `central`. Never used in a response.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tenant(id) => write!(f, "tenant {id}"),
            Self::AllTenants => f.write_str("all tenants"),
            Self::Central => f.write_str("central"),
        }
    }
}

/// One maintenance entry: what the 503 says, how long clients wait, and when it started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceState {
    /// The operator's message, or `None` for [`DEFAULT_MAINTENANCE_MESSAGE`].
    pub message: Option<String>,
    /// The `Retry-After` value, or `None` for [`DEFAULT_RETRY_AFTER_SECONDS`].
    pub retry_after_seconds: Option<u64>,
    /// When maintenance started, in seconds since the Unix epoch. Kept when the message changes.
    pub started_at: u64,
}

impl MaintenanceState {
    /// A checked entry. See the module documentation for the message rules; `retry_after_seconds`
    /// must be between 1 and [`MAX_RETRY_AFTER_SECONDS`].
    pub fn new(
        message: Option<String>,
        retry_after_seconds: Option<u64>,
        started_at: u64,
    ) -> Result<Self, MaintenanceError> {
        if let Some(text) = &message {
            if text.trim().is_empty() {
                return Err(MaintenanceError::InvalidMessage("it is blank"));
            }
            if text.chars().count() > MAX_MESSAGE_CHARS {
                return Err(MaintenanceError::InvalidMessage("it is too long"));
            }
            if text.chars().any(char::is_control) {
                return Err(MaintenanceError::InvalidMessage(
                    "it contains control characters",
                ));
            }
        }
        if let Some(seconds) = retry_after_seconds
            && !(1..=MAX_RETRY_AFTER_SECONDS).contains(&seconds)
        {
            return Err(MaintenanceError::InvalidRetryAfter(seconds));
        }
        Ok(Self {
            message,
            retry_after_seconds,
            started_at,
        })
    }

    /// The 503 body: the message, or [`DEFAULT_MAINTENANCE_MESSAGE`].
    pub fn body(&self) -> &str {
        self.message
            .as_deref()
            .unwrap_or(DEFAULT_MAINTENANCE_MESSAGE)
    }

    /// The `Retry-After` seconds: the configured value, or [`DEFAULT_RETRY_AFTER_SECONDS`].
    pub fn retry_after(&self) -> u64 {
        self.retry_after_seconds
            .unwrap_or(DEFAULT_RETRY_AFTER_SECONDS)
    }

    /// Whether `other` shows the same message and `Retry-After` (the start time is ignored).
    pub fn same_settings(&self, other: &Self) -> bool {
        self.message == other.message && self.retry_after_seconds == other.retry_after_seconds
    }
}

/// Seconds since the Unix epoch now (0 if the clock is before it).
pub fn now_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Why a maintenance value was refused. The message text is never repeated.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MaintenanceError {
    /// The message is blank, too long or has control characters (the reason says which).
    InvalidMessage(&'static str),
    /// `Retry-After` is 0 or above [`MAX_RETRY_AFTER_SECONDS`].
    InvalidRetryAfter(u64),
    /// A stored scope key is none of `tenant:<id>`, `all` or `central`.
    InvalidScope,
    /// The tenant id in a scope is invalid.
    Tenant(TenantError),
}

impl fmt::Display for MaintenanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMessage(reason) => write!(
                f,
                "invalid maintenance message: {reason} (at most {MAX_MESSAGE_CHARS} characters, \
                 not blank, no control characters)"
            ),
            Self::InvalidRetryAfter(seconds) => write!(
                f,
                "invalid --retry-after {seconds}: use 1 to {MAX_RETRY_AFTER_SECONDS} seconds"
            ),
            Self::InvalidScope => f.write_str("invalid stored maintenance scope"),
            Self::Tenant(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for MaintenanceError {}

impl From<TenantError> for MaintenanceError {
    fn from(err: TenantError) -> Self {
        Self::Tenant(err)
    }
}

#[cfg(test)]
mod tests;
