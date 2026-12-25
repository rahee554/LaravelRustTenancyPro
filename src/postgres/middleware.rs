//! The `PostgresTenantConnection` middleware: [`TenantConnection`](crate::TenantConnection) for
//! PostgreSQL tenant servers.

use std::sync::Arc;

use laravel::db::{self, DatabaseManager};
use laravel::http::{Middleware, Next, Request, Response};

use super::connection::PostgresConnectionSettings;
use super::routing::route_postgres;
use crate::config::TenancyConfig;
use crate::identity::admission;
use crate::middleware::{
    ConnectionSettings, RoutingError, TenantContext, forget_outdated, not_found,
};
use crate::pool::{PoolBudget, PoolError, PoolLimits, PoolLimitsError};
use crate::queue::stamp_dispatch;
use crate::tenancy::lend;

/// Middleware that runs the request on its tenant's PostgreSQL connection. Clones share one
/// [`PoolBudget`], so the limits hold across route groups. Same contract as the MySQL
/// middleware: no tenant, or a tenant that is not servable, gets the canonical not-found response
/// and never the central connection. A tenant whose record names another engine gets the fixed 500.
/// To serve PostgreSQL tenants next to others use `TenantConnection` with
/// [`TenantEngine::postgres`](crate::TenantEngine::postgres) in its
/// [`TenantEngines`](crate::TenantEngines).
#[derive(Clone, Debug)]
pub struct PostgresTenantConnection {
    pools: PoolBudget,
    settings: PostgresConnectionSettings,
}

impl PostgresTenantConnection {
    /// Uses `pools` (shared) and `settings` for every request.
    pub fn new(pools: PoolBudget, settings: PostgresConnectionSettings) -> Self {
        Self { pools, settings }
    }

    /// Builds the budget and timeouts from `TENANCY_PRO_POOL_*` / `TENANCY_PRO_MAX_ACTIVE_POOLS`,
    /// with TLS required (`SslMode::Require`, the crate default; override it on the settings for a
    /// local server without TLS).
    ///
    /// # Errors
    ///
    /// [`PoolLimitsError`] when the configured limits are inconsistent.
    pub fn from_config(config: &TenancyConfig) -> Result<Self, PoolLimitsError> {
        Ok(Self::new(
            PoolBudget::new(PoolLimits::from_config(config)?),
            PostgresConnectionSettings::new(ConnectionSettings::from_config(config)),
        ))
    }

    /// The shared pool budget.
    pub fn pools(&self) -> &PoolBudget {
        &self.pools
    }
}

impl Middleware for PostgresTenantConnection {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let lease = {
            let manager = db::manager();
            let registrar: &DatabaseManager = &manager;
            route_postgres(
                request.extension::<TenantContext>(),
                &self.pools,
                &self.settings,
                registrar,
            )
        };
        let lease = match lease {
            Ok(lease) => Arc::new(lease),
            Err(err) => {
                forget_outdated(&request, &self.pools);
                return refuse(&err);
            }
        };
        if let Err(refusal) = admission::pool(&lease, None).await {
            return refuse(&refusal.into());
        }
        // Reached only with a servable tenant: `route_postgres` refused the rest.
        if let Some(context) = request.extension::<TenantContext>() {
            stamp_dispatch(context);
            lend(&lease);
        }
        let connection = lease.connection_name().to_owned();
        let response = db::using_connection(connection, next.run(request)).await;
        drop(lease);
        Ok(response)
    }
}

/// What a client is told when no pool could be leased. The counts stay in `RoutingError`.
const BUSY_MESSAGE: &str = "tenant connections are busy; retry later";

/// No tenant and a tenant that is not servable get the canonical not-found bytes; the temporary
/// (503) and configuration (500) failures stay framework errors.
fn refuse(err: &RoutingError) -> laravel::Result<Response> {
    match err {
        RoutingError::MissingTenant | RoutingError::NotServable(_) => Ok(not_found()),
        // A wiring mismatch does not pass by waiting: the same fixed answer as bad settings.
        RoutingError::Pool(PoolError::EngineMismatch) => {
            let answer = RoutingError::InvalidSettings;
            Err(laravel::abort_with(answer.status(), answer.to_string()))
        }
        RoutingError::Pool(_) | RoutingError::Unverified => {
            Err(laravel::abort_with(err.status(), BUSY_MESSAGE))
        }
        RoutingError::InvalidSettings => Err(laravel::abort_with(err.status(), err.to_string())),
    }
}
