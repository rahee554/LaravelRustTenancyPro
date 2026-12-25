//! Which tenant the running code is in, and why it is in none.

use std::fmt;

use laravel::context::{Context, get_hidden};
use laravel::db;

use crate::pool::connection_name_of;
use crate::queue::TENANT_MARKER;
use crate::tenant::TenantId;

/// Why there is no tenant to work in. It never means that the central database is used instead.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum NoTenant {
    /// The code runs outside the application, as in a task started with `tokio::spawn`.
    OutsideApplication,
    /// No tenant is set: central code.
    Missing,
    /// The tenant marker is not a valid tenant id.
    Invalid,
    /// The marker names a tenant, but the default connection is not that tenant's.
    ScopeMismatch,
    /// The code is already in another tenant. One tenant's work never enters another's.
    Conflict,
    /// The request or job that held the tenant's pool has ended, so the pool cannot be kept.
    Ended,
    /// The tenant does not exist.
    Unknown(TenantId),
    /// The tenant exists but is not active.
    NotServable(TenantId),
    /// The tenant could not be opened. Fixed text without connection details.
    Unavailable(&'static str),
}

impl fmt::Display for NoTenant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutsideApplication => f.write_str(
                "no tenant: this code runs outside the application; start tasks with `tenancy::spawn`",
            ),
            Self::Missing => f.write_str("no tenant is set for this code"),
            Self::Invalid => f.write_str("the tenant marker is not a valid tenant id"),
            Self::ScopeMismatch => {
                f.write_str("the default connection is not the one of the marked tenant")
            }
            Self::Conflict => f.write_str("this code is already in another tenant"),
            Self::Ended => f.write_str(
                "the tenant's request or job has ended; start the work before it ends, with `tenancy::spawn`",
            ),
            Self::Unknown(id) => write!(f, "unknown tenant `{id}`"),
            Self::NotServable(id) => write!(f, "tenant `{id}` is not active"),
            Self::Unavailable(reason) => write!(f, "the tenant is not available: {reason}"),
        }
    }
}

impl std::error::Error for NoTenant {}

/// The tenant the running code is in: the marker is set and the default connection is that
/// tenant's.
///
/// # Errors
///
/// [`NoTenant`] when either is missing or they do not agree.
pub fn current_tenant() -> Result<TenantId, NoTenant> {
    let marker = marker()?;
    inside(marker.as_deref(), &db::manager().default_connection_name())
}

/// The tenant that the running code is marked with, whatever its default connection is. For code
/// that has the marker but not yet the connection, such as a job's `failed` hook: pass the id to
/// [`within_tenant`](super::within_tenant).
///
/// # Errors
///
/// [`NoTenant`] when no valid marker is set.
pub fn marked_tenant() -> Result<TenantId, NoTenant> {
    marked(marker()?.as_deref())
}

/// The tenant whose cache entries the running code may use: the marked one, unless the default
/// connection is another tenant's. The marker is enough, because the queue releases a job's locks
/// and reads its debounce record before the tenant's connection is there.
pub(crate) fn cache_tenant() -> Result<TenantId, NoTenant> {
    let marker = marker()?;
    let connection = db::manager().default_connection_name();
    if marker.is_none() && connection.contains("tenant:") {
        return Err(NoTenant::ScopeMismatch);
    }
    let id = marked(marker.as_deref())?;
    may_enter(&id, marker.as_deref(), &connection).map_err(|_| NoTenant::ScopeMismatch)?;
    Ok(id)
}

/// The raw marker. `Context::current` comes first: `get_hidden` panics outside the application.
pub(super) fn marker() -> Result<Option<String>, NoTenant> {
    Context::current().ok_or(NoTenant::OutsideApplication)?;
    Ok(get_hidden::<String>(TENANT_MARKER))
}

fn marked(marker: Option<&str>) -> Result<TenantId, NoTenant> {
    TenantId::new(marker.ok_or(NoTenant::Missing)?).map_err(|_| NoTenant::Invalid)
}

/// The tenant of code with this marker and default connection.
pub(super) fn inside(marker: Option<&str>, connection: &str) -> Result<TenantId, NoTenant> {
    let id = marked(marker)?;
    if connection == connection_name_of(&id) {
        Ok(id)
    } else {
        Err(NoTenant::ScopeMismatch)
    }
}

/// Whether code with this marker and default connection may enter tenant `id`: it is in no tenant,
/// or in `id` already. A task of `run_each` without an application has a connection and no marker,
/// and a seeder runs on `seed:tenant:<id>`, so the connection is looked at too.
pub(super) fn may_enter(
    id: &TenantId,
    marker: Option<&str>,
    connection: &str,
) -> Result<(), NoTenant> {
    if marker.is_some() && marked(marker)? != *id {
        return Err(NoTenant::Conflict);
    }
    let scope = connection.strip_prefix("seed:").unwrap_or(connection);
    match scope.strip_prefix("tenant:") {
        Some(other) if other != id.as_str() => Err(NoTenant::Conflict),
        _ => Ok(()),
    }
}
