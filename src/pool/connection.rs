//! Connection naming and the registration interface the budget calls.

use std::path::Path;

use crate::scope::TenantScope;
use crate::tenant::{Tenant, TenantId};

/// The connection name a tenant's queries run on, `tenant:<id>`. The id is validated
/// (`[a-z0-9][a-z0-9_-]{0,63}`), so the name cannot collide across tenants.
pub fn tenant_connection_name(scope: &TenantScope) -> String {
    connection_name_of(scope.tenant_id())
}

/// The same name for a tenant id the pool already holds from a resolved [`Tenant`].
pub(crate) fn connection_name_of(tenant: &TenantId) -> String {
    format!("tenant:{}", tenant.as_str())
}

/// The database engine a tenant connection is registered for. The budget records it with each
/// open pool and never hands a pool registered for one engine to a caller of another
/// ([`PoolError::EngineMismatch`](super::PoolError::EngineMismatch)), so an HTTP request and a
/// queued job that share a budget cannot run on each other's driver.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ConnectionEngine {
    /// MySQL (the default `TenantConnection`).
    #[default]
    MySql,
    /// PostgreSQL (`PostgresTenantConnection`).
    Postgres,
    /// A SQLite file per tenant (ADR-0009).
    Sqlite,
}

/// Registers and unregisters tenant connections with the database layer. Called with the budget's
/// lock held: implementations must be quick, non-blocking, and must not use the budget.
pub trait ConnectionSink {
    /// Register `name` as `tenant`'s connection, with a pool of at most `max_connections`.
    fn register(&self, name: &str, tenant: &Tenant, max_connections: u32);
    /// Unregister `name`. Its pool closes once its checked-out connections are returned.
    fn unregister(&self, name: &str);
    /// The engine this sink registers connections for. Defaults to MySQL; a sink for another
    /// engine must say so, or the budget would treat its pools as MySQL ones.
    fn engine(&self) -> ConnectionEngine {
        ConnectionEngine::MySql
    }
    /// For an engine with one database file per tenant (SQLite), the canonical directory this
    /// sink opens tenant files in; `None` (the default) for a server engine. The budget records it
    /// with each open pool and refuses a sink with another directory
    /// ([`PoolError::EngineMismatch`](super::PoolError::EngineMismatch)), so two SQLite layers
    /// sharing a budget never reuse each other's file. Never printed.
    fn directory(&self) -> Option<&Path> {
        None
    }
}
