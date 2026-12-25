//! Database-per-tenant routing for PostgreSQL: the shared pool budget, a PostgreSQL connection
//! configuration, and a registrar that is the framework's `DatabaseManager` in production.

use laravel::config::database::ConnectionConfig;
use laravel::db::DatabaseManager;

use super::connection::PostgresConnectionSettings;
use crate::middleware::{RoutingError, TenantContext, admit_shared, route};
use crate::pool::{ConnectionEngine, ConnectionSink, PoolBudget, PoolLease};
use crate::tenant::Tenant;

/// Where tenant connections are registered. The budget calls it with its lock held, so an
/// implementation must be quick, must not block on I/O and must not use the budget.
pub trait ConnectionRegistrar {
    /// Register `config` under `name`, replacing any earlier entry.
    fn add(&self, name: &str, config: ConnectionConfig);
    /// Remove `name`. Its pool closes once its checked-out connections are returned.
    fn remove(&self, name: &str);
}

/// The framework's registry. `add_connection` and `remove_connection` only swap an entry in a map
/// under a short mutex and open nothing (`laravel-rust-database-0.5.0/src/db.rs:293`, `:460`).
impl ConnectionRegistrar for DatabaseManager {
    fn add(&self, name: &str, config: ConnectionConfig) {
        self.add_connection(name, config);
    }

    fn remove(&self, name: &str) {
        self.remove_connection(name);
    }
}

/// Bridges the budget's [`ConnectionSink`] to a registrar. The configuration is built, and so
/// validated, before the budget is touched; `None` without a servable tenant.
struct PgSink<'a> {
    registrar: &'a dyn ConnectionRegistrar,
    config: Option<ConnectionConfig>,
}

impl ConnectionSink for PgSink<'_> {
    fn register(&self, name: &str, _tenant: &Tenant, _max_connections: u32) {
        if let Some(config) = &self.config {
            self.registrar.add(name, config.clone());
        }
    }

    fn unregister(&self, name: &str) {
        self.registrar.remove(name);
    }

    fn engine(&self) -> ConnectionEngine {
        ConnectionEngine::Postgres
    }
}

/// Decides the PostgreSQL connection for one request or job: a lease on the context tenant's
/// pool, or an error. It fails closed:
///
/// - no context: [`RoutingError::MissingTenant`], nothing registered, no connection name;
/// - a tenant that is not servable: [`RoutingError::NotServable`], nothing registered;
/// - invalid settings (host, database name or user): [`RoutingError::InvalidSettings`], checked
///   before the budget is touched, so no pool is registered or evicted for it.
///
/// # Errors
///
/// [`RoutingError`] as above, or [`RoutingError::Pool`] when the budget refuses a pool.
pub fn route_postgres(
    context: Option<&TenantContext>,
    pools: &PoolBudget,
    settings: &PostgresConnectionSettings,
    registrar: &dyn ConnectionRegistrar,
) -> Result<PoolLease, RoutingError> {
    admit_shared(context, pools)?;
    let config = match context {
        Some(context) if context.tenant().status.is_servable() => Some(
            settings
                .connection_config(context.tenant(), pools.limits().max_connections())
                .map_err(|_| RoutingError::InvalidSettings)?,
        ),
        _ => None,
    };
    let sink = PgSink { registrar, config };
    route(context, pools, &sink)
}
