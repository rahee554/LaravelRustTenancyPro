//! Connection naming and the registration interface the budget calls.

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

/// Registers and unregisters tenant connections with the database layer. Called with the budget's
/// lock held: implementations must be quick, non-blocking, and must not use the budget.
pub trait ConnectionSink {
    /// Register `name` as `tenant`'s connection, with a pool of at most `max_connections`.
    fn register(&self, name: &str, tenant: &Tenant, max_connections: u32);
    /// Unregister `name`. Its pool closes once its checked-out connections are returned.
    fn unregister(&self, name: &str);
}
