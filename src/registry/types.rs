//! Registry configuration and error types.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use crate::domain::DomainError;
use crate::tenant::TenantStatus;

/// Cache sizes and lifetimes for a [`TenantRegistry`](super::TenantRegistry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryConfig {
    /// Maximum number of cached tenants (hosts).
    pub max_entries: u64,
    /// How long a found tenant stays cached.
    pub ttl: Duration,
    /// Maximum number of cached unknown hosts.
    pub negative_max_entries: u64,
    /// How long an unknown host stays cached.
    pub negative_ttl: Duration,
}

impl Default for RegistryConfig {
    /// 10 000 tenants for one hour (the PHP `resolver_ttl` default), 10 000 unknown hosts for
    /// 30 seconds.
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            ttl: Duration::from_secs(3600),
            negative_max_entries: 10_000,
            negative_ttl: Duration::from_secs(30),
        }
    }
}

/// Why a lookup did not return a tenant. `E` is the loader's own error type.
#[derive(Debug)]
#[non_exhaustive]
pub enum RegistryError<E> {
    /// The host is not a valid hostname.
    InvalidHost(DomainError),
    /// No tenant owns this host.
    NotFound,
    /// The tenant exists but its status does not allow serving requests.
    NotServable(TenantStatus),
    /// The loader failed. A failure is never cached: single flight shares it only with the tasks
    /// already waiting on that same load, and the next lookup calls the loader again.
    Loader(LoaderError<E>),
}

impl<E> fmt::Display for RegistryError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHost(e) => write!(f, "invalid host: {e}"),
            Self::NotFound => f.write_str("no tenant for this host"),
            Self::NotServable(status) => write!(f, "tenant is not servable (status {status:?})"),
            Self::Loader(_) => f.write_str("tenant lookup failed"),
        }
    }
}

impl<E: fmt::Debug> std::error::Error for RegistryError<E> {}

/// A loader failure, shared among all tasks that waited for the same load.
pub struct LoaderError<E>(pub(super) Arc<E>);

impl<E> LoaderError<E> {
    /// The error the loader returned.
    pub fn inner(&self) -> &E {
        &self.0
    }
}

impl<E: fmt::Debug> fmt::Debug for LoaderError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LoaderError").field(self.inner()).finish()
    }
}
