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
use crate::middleware::{ConnectionSettings, RoutingError, TenantEngine, route};
use crate::pool::{ConnectionEngine, ConnectionSink, PoolBudget, PoolError, PoolLease};
use crate::queue::{JobPolicy, JobRefusal, TenantStamp, restore_tenant};
use crate::scope::TenantScope;
use crate::tenant::{Tenant, TenantId};

/// Loads a tenant by id from the central registry (the `tenants` table). The worker calls it
/// once per job attempt, so a suspended or deleted tenant is seen at its next job. The loader is
/// the application's trusted registry: the crate checks the returned id and status, not the data.
pub trait TenantLoader: Send + Sync + 'static {
    /// The tenant with this id, `Ok(None)` when none exists, or an error when the lookup failed.
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>>;
}

/// Why a job could not get a tenant connection.
#[derive(Debug)]
pub(super) enum Denied {
    /// Refused by the stamp, the tenant's status or the queue. Handled per [`JobPolicy`].
    Refused(JobRefusal),
    /// The pool budget is full. The job is released and tried again later.
    Busy,
    /// A fixed, safe message. The job fails; it is never run without a tenant.
    Unavailable(&'static str),
}

/// What the tenant job middleware needs from the application.
#[derive(Clone)]
pub struct TenantJobRuntime {
    loader: Arc<dyn TenantLoader>,
    pools: PoolBudget,
    settings: ConnectionSettings,
    /// The engine of every tenant database, when set explicitly; otherwise the container's
    /// [`TenantEngine`] is used, and a job fails when there is none (no MySQL default).
    engine: Option<TenantEngine>,
    policy: JobPolicy,
}

impl fmt::Debug for TenantJobRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantJobRuntime")
            .field("pools", &self.pools.stats())
            .field("engine", &self.engine.as_ref().map(TenantEngine::kind))
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

/// Fixed refusal when neither the runtime nor the container names a tenant database engine.
const NO_ENGINE: &str = "the tenant database engine is not registered";
/// Fixed refusal when the job's engine is not the one its tenant's connection belongs to.
const OTHER_ENGINE: &str = "tenant connection belongs to another database engine";

impl TenantJobRuntime {
    /// Builds the runtime. Pass a clone of the [`PoolBudget`] the HTTP `TenantConnection` uses, so
    /// jobs and requests share one limit.
    ///
    /// The runtime has no engine of its own until [`with_engine`](Self::with_engine). Without one,
    /// each job uses the [`TenantEngine`] registered in the container (the provider's
    /// `with_http` registers the HTTP layer's); with neither, the job fails closed. It never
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
            engine: None,
            policy: JobPolicy::default(),
        }
    }

    /// Opens tenant databases on `engine`. Pass the HTTP layer's
    /// ([`TenantConnection::engine`](crate::TenantConnection::engine)): a job then opens the same
    /// file or server as a request for its tenant. When the container also holds a
    /// [`TenantEngine`] that is not the same ([`TenantEngine::same_as`]), every job is refused.
    /// If the HTTP layer disagrees while sharing a budget, the budget refuses the job
    /// ([`PoolError::EngineMismatch`]) instead of reusing the other engine's connection.
    #[must_use]
    pub fn with_engine(mut self, engine: TenantEngine) -> Self {
        self.engine = Some(engine);
        self
    }

    /// The engine set with [`with_engine`](Self::with_engine); `None` means the container's.
    pub fn engine(&self) -> Option<&TenantEngine> {
        self.engine.as_ref()
    }

    /// The engine this job opens its tenant database with: the runtime's and the container's must
    /// agree when both exist; one of them must exist. Must run inside the application.
    async fn job_engine(&self) -> Result<TenantEngine, Denied> {
        // `resolve` fails when no `TenantEngine` is registered
        // (`laravel-rust-core-0.4.0/src/container/mod.rs:229-249`); the container never builds
        // one from `Default`.
        let registered = laravel::resolve::<TenantEngine>().await.ok();
        match (&self.engine, registered) {
            (Some(own), Some(registered)) if !own.same_as(&registered) => {
                Err(Denied::Unavailable(OTHER_ENGINE))
            }
            (Some(own), _) => Ok(own.clone()),
            (None, Some(registered)) => Ok((*registered).clone()),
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
        let engine = self.job_engine().await?;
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
        };
        route(Some(&context), &self.pools, &sink).map_err(|err| match err {
            RoutingError::Pool(PoolError::EngineMismatch) => Denied::Unavailable(OTHER_ENGINE),
            RoutingError::Pool(_) => Denied::Busy,
            RoutingError::NotServable(_) | RoutingError::MissingTenant => {
                Denied::Unavailable("tenant is not available")
            }
            RoutingError::InvalidSettings => {
                Denied::Unavailable("tenant database settings are invalid")
            }
        })
    }
}

/// Registers the tenant connection with the framework's `DatabaseManager` (`add_connection` /
/// `remove_connection`, `laravel-rust-database-0.4.0/src/db.rs:293`, `:460`). The HTTP layer has
/// the same sink in `middleware/layer.rs`; it is private there.
struct ManagerSink<'a> {
    manager: &'a DatabaseManager,
    config: ConnectionConfig,
    engine: &'a TenantEngine,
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
}
