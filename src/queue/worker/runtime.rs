//! The service a worker needs to enter a tenant: where tenants are loaded from, the pool budget
//! and the refusal policy. Register one with `Registrar::instance`; [`TenantJob`] resolves it
//! with `laravel::resolve` while the job runs (see the module docs).
//!
//! [`TenantJob`]: super::TenantJob

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, DatabaseManager};

use crate::backend::{BackendError, BoxFuture};
use crate::identity::{Refusal, admission};
use crate::middleware::{
    ConnectionSettings, RoutingError, TenantContext, TenantEngine, TenantEngines, admit_shared,
    registered_engines, route,
};
use crate::pool::{ConnectionEngine, ConnectionSink, PoolBudget, PoolError, PoolLease};
use crate::queue::{JobPolicy, JobRefusal, TenantStamp, restore_tenant};
use crate::scope::TenantScope;
use crate::servers::Pin;
use crate::tenant::{Tenant, TenantDatabase, TenantId};

/// Loads a tenant by id from the central registry (the `tenants` table). The worker calls it
/// once per job attempt, so a suspended or deleted tenant is seen at its next job. The loader is
/// the application's trusted registry: the crate checks the returned id and status, not the data.
pub trait TenantLoader: Send + Sync + 'static {
    /// The tenant with this id, `Ok(None)` when none exists, or an error when the lookup failed.
    /// Read the registry on every call: a cached record would count as newer than it is and could
    /// bring back the login from before a rotation.
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>>;
}

/// Why a job could not get a tenant connection.
#[derive(Debug)]
pub(crate) enum Denied {
    /// Refused by the stamp, the tenant's status or the queue. Handled per [`JobPolicy`].
    Refused(JobRefusal),
    /// The pool budget is full. The job is released and tried again later.
    Busy,
    /// The tenant moved to another database after its record was read. Trying again helps only with
    /// a record that is read again.
    Outdated,
    /// A fixed, safe message. The job fails; it is never run without a tenant.
    Unavailable(&'static str),
}

/// What the tenant job middleware needs from the application.
#[derive(Clone)]
pub struct TenantJobRuntime {
    loader: Arc<dyn TenantLoader>,
    pools: PoolBudget,
    settings: ConnectionSettings,
    /// The engines of the tenant databases, when set explicitly; otherwise the container's are
    /// used, and a job fails when there are none (no MySQL default).
    engines: Option<TenantEngines>,
    policy: JobPolicy,
}

impl fmt::Debug for TenantJobRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantJobRuntime")
            .field("pools", &self.pools.stats())
            .field("engines", &self.engines.as_ref().map(TenantEngines::kinds))
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

/// Fixed refusal when neither the runtime nor the container names a tenant database engine.
const NO_ENGINE: &str = "the tenant database engine is not registered";
/// Fixed refusal when the job's engine is not the one its tenant's connection belongs to.
const OTHER_ENGINE: &str = "tenant connection belongs to another database engine";
/// Fixed refusal when the engine stored with the tenant is not one of the configured engines.
const NOT_CONFIGURED: &str = "the tenant's database engine is not configured";

impl TenantJobRuntime {
    /// Builds the runtime. Pass a clone of the [`PoolBudget`] the HTTP `TenantConnection` uses, so
    /// jobs and requests share one limit.
    ///
    /// The runtime has no engine of its own until [`with_engine`](Self::with_engine). Without one,
    /// each job uses the [`TenantEngines`] or the [`TenantEngine`] registered in the container (the
    /// provider's `with_http` registers the HTTP layer's); with neither, the job fails closed. It never
    /// assumes MySQL, so a worker process wired for SQLite cannot open a tenant's MySQL host.
    ///
    /// [`PoolBudget`]: crate::pool::PoolBudget
    pub fn new(
        loader: Arc<dyn TenantLoader>,
        pools: PoolBudget,
        settings: ConnectionSettings,
    ) -> Self {
        Self {
            loader,
            pools,
            settings,
            engines: None,
            policy: JobPolicy::default(),
        }
    }

    /// Opens tenant databases on one [`TenantEngine`], or on the one of several [`TenantEngines`]
    /// that is stored with the tenant. Pass the HTTP layer's
    /// ([`TenantConnection::engines`](crate::TenantConnection::engines)): a job then opens the same
    /// file or server as a request for its tenant. A job whose tenant names an engine that is not
    /// configured fails. When the container also holds engines, a job is refused unless both pick
    /// the same one for its tenant ([`TenantEngine::same_as`]).
    /// If the HTTP layer disagrees while sharing a budget, the budget refuses the job
    /// ([`PoolError::EngineMismatch`]) instead of reusing the other engine's connection.
    #[must_use]
    pub fn with_engine(mut self, engines: impl Into<TenantEngines>) -> Self {
        self.engines = Some(engines.into());
        self
    }

    /// The default engine set with [`with_engine`](Self::with_engine); `None` means the container's.
    pub fn engine(&self) -> Option<&TenantEngine> {
        self.engines.as_ref().map(TenantEngines::default_engine)
    }

    /// The engines set with [`with_engine`](Self::with_engine); `None` means the container's.
    pub fn engines(&self) -> Option<&TenantEngines> {
        self.engines.as_ref()
    }

    /// The engine this job opens `database` with: the one stored with the tenant, or the default.
    /// The runtime's engines and the container's must pick the same one when both exist; one of
    /// them must exist.
    pub(super) async fn job_engine(
        &self,
        database: &TenantDatabase,
    ) -> Result<TenantEngine, Denied> {
        let registered = registered_engines()
            .await
            .map_err(|_| Denied::Unavailable(OTHER_ENGINE))?;
        let pick = |engines: &TenantEngines| {
            engines
                .resolve(database)
                .cloned()
                .map_err(|_| Denied::Unavailable(NOT_CONFIGURED))
        };
        match (&self.engines, registered) {
            (Some(own), Some(registered)) => {
                let own = pick(own)?;
                if own.same_as(&pick(&registered)?) {
                    Ok(own)
                } else {
                    Err(Denied::Unavailable(OTHER_ENGINE))
                }
            }
            (Some(own), None) => pick(own),
            (None, Some(registered)) => pick(&registered),
            (None, None) => Err(Denied::Unavailable(NO_ENGINE)),
        }
    }

    /// Sets what happens to a job of an unknown or unservable tenant. The default fails both.
    #[must_use]
    pub fn with_policy(mut self, policy: JobPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// The refusal policy.
    pub fn policy(&self) -> JobPolicy {
        self.policy
    }

    /// Loads the stamped tenant and returns its scope, without leasing a pool. For jobs that need
    /// the tenant's identity but not its database (queued mail). The same refusals as a lease apply.
    pub async fn scope_for(&self, stamp: &TenantStamp) -> Result<TenantScope, JobRefusal> {
        let loader = &*self.loader;
        let context = restore_tenant(
            stamp,
            self.policy,
            |id| async move { loader.load(&id).await },
        )
        .await?;
        TenantScope::of(&context).map_err(|_| {
            JobRefusal::UnservableTenant(stamp.id().clone(), self.policy.unservable_tenant)
        })
    }

    /// The application's tenant loader.
    pub(crate) fn loader(&self) -> &dyn TenantLoader {
        &*self.loader
    }

    /// How many tenant pools the budget holds at once.
    pub(crate) fn pool_capacity(&self) -> u32 {
        self.pools.limits().pool_capacity()
    }

    /// Loads the stamped tenant, checks it may run work and leases its pool. Must run inside the
    /// application (it reads the database manager).
    pub(super) async fn lease(&self, stamp: &TenantStamp) -> Result<PoolLease, Denied> {
        let loader = &*self.loader;
        let context = restore_tenant(
            stamp,
            self.policy,
            |id| async move { loader.load(&id).await },
        )
        .await
        .map_err(Denied::Refused)?;
        self.lease_context(&context).await
    }

    /// Leases the pool of a tenant that is resolved already. Must run inside the application.
    ///
    /// While the tenant moves to another database it is [`Denied::Busy`]: a job is tried later.
    pub(crate) async fn lease_context(&self, context: &TenantContext) -> Result<PoolLease, Denied> {
        match crate::moves::guard::is_moving(&context.tenant().id).await {
            Ok(false) => {}
            Ok(true) | Err(_) => return Err(Denied::Busy),
        }
        let lease = self.lease_resolved(context).await;
        // Whatever the refusal was, a record from before a move is the reason to look at first.
        if lease.is_err() && self.pools.is_outdated(context.tenant(), context.read()) {
            return Err(Denied::Outdated);
        }
        lease
    }

    async fn lease_resolved(&self, context: &TenantContext) -> Result<PoolLease, Denied> {
        admit_shared(Some(context), &self.pools).map_err(|_| Denied::Outdated)?;
        let pin = admission::server(context.tenant()).await.map_err(denied)?;
        let engine = self.job_engine(&context.tenant().database).await?;
        let tenant = context.tenant();
        engine.ready(&tenant.id, &tenant.database.name).await;
        let config = engine
            .connection_config(
                &self.settings,
                context.tenant(),
                self.pools.limits().max_connections(),
            )
            .map_err(|_| Denied::Unavailable("tenant database settings are invalid"))?;
        let manager = db::manager();
        let sink = ManagerSink {
            manager: &manager,
            config,
            engine: &engine,
            pin: pin.as_ref().map(Pin::key),
        };
        let lease = route(Some(context), &self.pools, &sink).map_err(|err| match err {
            RoutingError::Pool(PoolError::EngineMismatch) => Denied::Unavailable(OTHER_ENGINE),
            RoutingError::Pool(_) | RoutingError::Unverified => Denied::Busy,
            RoutingError::NotServable(_) | RoutingError::MissingTenant => {
                Denied::Unavailable("tenant is not available")
            }
            RoutingError::InvalidSettings => {
                Denied::Unavailable("tenant database settings are invalid")
            }
        })?;
        admission::pool(&lease, pin.as_ref())
            .await
            .map_err(denied)?;
        Ok(lease)
    }
}

/// A database or server that does not answer now is tried again later, like a full budget.
fn denied(refusal: Refusal) -> Denied {
    match refusal {
        Refusal::Refused => Denied::Unavailable(
            "the tenant's database is not its own, or its server is not trusted",
        ),
        Refusal::Unavailable => Denied::Busy,
    }
}

/// Registers the tenant connection with the framework's `DatabaseManager` (`add_connection` /
/// `remove_connection`, `laravel-rust-database-0.5.0/src/db.rs:293`, `:460`). The HTTP layer has
/// the same sink in `middleware/layer.rs`; it is private there.
struct ManagerSink<'a> {
    manager: &'a DatabaseManager,
    config: ConnectionConfig,
    engine: &'a TenantEngine,
    pin: Option<&'a str>,
}

impl ConnectionSink for ManagerSink<'_> {
    fn register(&self, name: &str, _tenant: &Tenant, _max_connections: u32) {
        self.manager.add_connection(name, self.config.clone());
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

    fn pin(&self) -> Option<&str> {
        self.pin
    }
}
