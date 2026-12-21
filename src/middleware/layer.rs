//! The `TenantConnection` middleware and its registration sink.

use std::path::Path;

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, DatabaseManager};
use laravel::http::{Middleware, Next, Request, Response};

use super::context::TenantContext;
use super::engine::TenantEngine;
use super::not_found::not_found;
use super::routing::{RoutingError, route};
use super::settings::ConnectionSettings;
use crate::config::TenancyConfig;
use crate::pool::{
    ConnectionEngine, ConnectionSink, PoolBudget, PoolError, PoolLimits, PoolLimitsError,
};
use crate::queue::stamp_dispatch;
#[cfg(feature = "sqlite")]
use crate::sqlite::SqliteDirectory;
use crate::tenant::Tenant;

/// Registers tenant connections with the framework's `DatabaseManager`
/// (`add_connection` / `remove_connection`, `laravel-rust-database-0.3.0/src/db.rs:291`,
/// `:458`). Both only update the manager's map; pools open lazily on first query.
struct ManagerSink<'a> {
    manager: &'a DatabaseManager,
    /// Built (and so validated) before the budget is touched; `None` without a servable tenant.
    config: Option<ConnectionConfig>,
    /// The engine `config` is for; the budget refuses an open pool of another engine or SQLite
    /// directory.
    engine: &'a TenantEngine,
}

impl ConnectionSink for ManagerSink<'_> {
    fn register(&self, name: &str, _tenant: &Tenant, _max_connections: u32) {
        if let Some(config) = &self.config {
            self.manager.add_connection(name, config.clone());
        }
    }

    fn unregister(&self, name: &str) {
        self.manager.remove_connection(name);
    }

    fn engine(&self) -> ConnectionEngine {
        self.engine.kind()
    }

    fn directory(&self) -> Option<&Path> {
        self.engine.directory()
    }
}

/// Middleware that runs the request on its tenant's connection. Clone it to attach it to
/// several route groups: clones share one [`PoolBudget`], so the limits hold across them.
///
/// Tenant databases are MySQL by default. With feature `sqlite`,
/// [`with_sqlite_directory`](Self::with_sqlite_directory) makes every tenant this middleware
/// serves a SQLite file in that directory instead (ADR-0009). Hand [`engine`](Self::engine) to
/// the queue worker ([`TenantJobRuntime::with_engine`](crate::queue::TenantJobRuntime::with_engine))
/// and the container (for `tenant:seed`) so they open the same engine.
#[derive(Clone, Debug)]
pub struct TenantConnection {
    pools: PoolBudget,
    settings: ConnectionSettings,
    /// The engine of every tenant database this middleware serves. Never read from a tenant.
    engine: TenantEngine,
}

impl TenantConnection {
    /// Uses `pools` (shared) and `settings` for every request, on MySQL.
    pub fn new(pools: PoolBudget, settings: ConnectionSettings) -> Self {
        Self {
            pools,
            settings,
            engine: TenantEngine::MySql,
        }
    }

    /// Serves every tenant from its SQLite file in `directory`: the `tenant:<id>` connection
    /// opens `{database name}.sqlite` there
    /// ([`ConnectionSettings::sqlite_connection_config`]). A file that is missing, a link, a
    /// directory, a device name or outside `directory` refuses the request with the fixed 500
    /// answer before any connection is registered; nothing
    /// falls back to MySQL, another file or the central database. The choice is per middleware
    /// value, so it is explicit in the application's wiring and never read from a tenant's host.
    #[cfg(feature = "sqlite")]
    #[must_use]
    pub fn with_sqlite_directory(self, directory: SqliteDirectory) -> Self {
        self.with_engine(TenantEngine::sqlite(directory))
    }

    /// Serves every tenant on `engine` ([`TenantEngine`]).
    #[must_use]
    pub fn with_engine(mut self, engine: TenantEngine) -> Self {
        self.engine = engine;
        self
    }

    /// The engine this middleware opens tenant databases with. Give the same value to the queue
    /// worker and register it in the container for `tenant:seed`.
    pub fn engine(&self) -> &TenantEngine {
        &self.engine
    }

    /// The timeouts every tenant connection gets.
    pub fn settings(&self) -> ConnectionSettings {
        self.settings
    }

    /// Builds the budget and timeouts from `TENANCY_PRO_POOL_*` / `TENANCY_PRO_MAX_ACTIVE_POOLS`.
    pub fn from_config(config: &TenancyConfig) -> Result<Self, PoolLimitsError> {
        Ok(Self::new(
            PoolBudget::new(PoolLimits::from_config(config)?),
            ConnectionSettings::from_config(config),
        ))
    }

    /// The shared pool budget.
    pub fn pools(&self) -> &PoolBudget {
        &self.pools
    }

    /// The connection configuration for `tenant` on this middleware's engine. Any error is the
    /// fixed `InvalidSettings` refusal.
    fn connection_config(&self, tenant: &Tenant) -> Result<ConnectionConfig, RoutingError> {
        self.engine
            .connection_config(
                &self.settings,
                tenant,
                self.pools.limits().max_connections(),
            )
            .map_err(|_| RoutingError::InvalidSettings)
    }
}

impl Middleware for TenantConnection {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let lease = {
            let manager = db::manager();
            let config = match request.extension::<TenantContext>() {
                Some(context) if context.tenant().status.is_servable() => Some(
                    self.connection_config(context.tenant())
                        .map_err(|err| abort(&err))?,
                ),
                _ => None,
            };
            let sink = ManagerSink {
                manager: &manager,
                config,
                engine: &self.engine,
            };
            route(request.extension::<TenantContext>(), &self.pools, &sink)
        };
        let lease = match lease {
            Ok(lease) => lease,
            Err(err) => return refuse(&err, request.wants_json()),
        };
        // Jobs dispatched from this request carry the tenant id the resolver put in the request
        // extensions (never raw input). Reached only with a servable tenant: `route` refused the rest.
        if let Some(context) = request.extension::<TenantContext>() {
            stamp_dispatch(context);
        }
        let connection = lease.connection_name().to_owned();
        let response = db::using_connection(connection, next.run(request)).await;
        drop(lease);
        Ok(response)
    }
}

/// What a client is told when no pool could be leased. Fixed: the pool counts and the reason
/// (budget full, or settings changed under a leased pool) stay in `RoutingError`'s `Display` and
/// `Debug`, for logs.
const BUSY_MESSAGE: &str = "tenant connections are busy; retry later";

fn abort(err: &RoutingError) -> laravel::Error {
    match err {
        // A wiring mismatch is a configuration failure: the same fixed answer as bad settings.
        RoutingError::Pool(PoolError::EngineMismatch) => {
            laravel::abort_with(err.status(), RoutingError::InvalidSettings.to_string())
        }
        _ => laravel::abort_with(err.status(), err.to_string()),
    }
}

/// The answer for a refused request. No tenant context and a tenant that is not servable get the
/// canonical not-found response, the same bytes `InitializeTenancy` sends for an unknown host, so
/// a client cannot tell a suspended tenant from a host nobody owns. A busy pool budget gets a
/// fixed 503 response ([`busy`]). The configuration failure (500) stays a framework error, which
/// the framework logs at error level.
fn refuse(err: &RoutingError, wants_json: bool) -> laravel::Result<Response> {
    match err {
        RoutingError::MissingTenant | RoutingError::NotServable(_) => Ok(not_found()),
        RoutingError::Pool(PoolError::EngineMismatch) => Err(abort(err)),
        RoutingError::Pool(_) => Ok(busy(err, wants_json)),
        _ => Err(abort(err)),
    }
}

/// The 503 for a budget that is full (or changed under a lease). It is expected under load, so it
/// is a response logged at warn, not an error the framework logs at error for every request. The
/// log line and the body are fixed text: no tenant id, pool count or reason.
fn busy(err: &RoutingError, wants_json: bool) -> Response {
    tracing::warn!(target: "tenancy_pro::pool", "tenant connection budget is busy; answered 503");
    let (content_type, body) = if wants_json {
        (
            "application/json",
            format!(r#"{{"message":"{BUSY_MESSAGE}"}}"#),
        )
    } else {
        ("text/plain; charset=utf-8", BUSY_MESSAGE.to_owned())
    };
    Response::new(body)
        .with_status(err.status())
        .with_header("content-type", content_type)
        .with_header("cache-control", "no-store")
}

#[cfg(all(test, feature = "sqlite"))]
mod sqlite_tests;
#[cfg(test)]
mod tests;
