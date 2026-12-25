//! Tenant identity on a job, and restoring it on the worker.

use std::fmt;
use std::future::Future;

use crate::middleware::TenantContext;
use crate::pool::ReadTime;
use crate::scope::TenantScope;
use crate::tenant::{Tenant, TenantId};

/// The tenant id as stored in a job payload. With the `laravel` feature, `TenantConnection` writes
/// it into the hidden context of every tenant request (`stamp_dispatch`), the dispatch copies it
/// into the payload, and the worker reads it back with [`from_payload`](Self::from_payload).
/// Application code does not write it. Without the framework, a caller builds the stamp where the
/// job is dispatched and passes [`as_str`](Self::as_str) along.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantStamp(TenantId);

impl TenantStamp {
    /// Stamps the tenant of the current request.
    pub fn from_context(context: &TenantContext) -> Self {
        Self(context.tenant().id.clone())
    }

    /// Stamps the tenant of a scope.
    pub fn new(scope: &TenantScope) -> Self {
        Self(scope.tenant_id().clone())
    }

    /// Reads the stamp from the payload field. A missing, empty or malformed value is refused
    /// (fail closed): the stored text is untrusted until validated.
    pub fn from_payload(raw: Option<&str>) -> Result<Self, JobRefusal> {
        let raw = raw
            .filter(|r| !r.is_empty())
            .ok_or(JobRefusal::MissingTenant)?;
        TenantId::new(raw)
            .map(Self)
            .map_err(|_| JobRefusal::InvalidTenant)
    }

    /// The id text to store in the job payload.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The tenant id.
    pub fn id(&self) -> &TenantId {
        &self.0
    }
}

/// What the worker does with a refused job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalAction {
    /// Mark the job failed, so an operator sees it and can retry it.
    Fail,
    /// Delete the job silently.
    Discard,
}

/// Per-reason handling of refused jobs. The default fails every refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobPolicy {
    /// For a tenant the registry does not know.
    pub unknown_tenant: RefusalAction,
    /// For a tenant that exists but is inactive, suspended or blocked.
    pub unservable_tenant: RefusalAction,
}

impl Default for JobPolicy {
    fn default() -> Self {
        Self {
            unknown_tenant: RefusalAction::Fail,
            unservable_tenant: RefusalAction::Fail,
        }
    }
}

/// Why a job did not run.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum JobRefusal {
    /// The payload carries no tenant id. Always fails the job.
    MissingTenant,
    /// The payload tenant id is not a valid id. Always fails the job.
    InvalidTenant,
    /// The tenant is not in the registry.
    UnknownTenant(TenantId, RefusalAction),
    /// The tenant exists but does not serve work.
    UnservableTenant(TenantId, RefusalAction),
    /// The registry lookup itself failed, for example during a short central database outage.
    /// The job never runs without a tenant. It is temporary ([`is_retryable`](Self::is_retryable)):
    /// the framework worker's `TenantJob` (feature `laravel`) releases the job to try
    /// again within its `tries`. [`action`](Self::action) still says `Fail`, for a caller of
    /// [`run_in_tenant`] that does not retry.
    LookupFailed(TenantId),
    /// The job came from the queue of one tenant but carries the marker of another. Always fails
    /// the job.
    QueueMismatch,
}

impl JobRefusal {
    /// What the worker should do with the job.
    pub fn action(&self) -> RefusalAction {
        match self {
            Self::UnknownTenant(_, a) | Self::UnservableTenant(_, a) => *a,
            _ => RefusalAction::Fail,
        }
    }

    /// Whether the refusal is temporary, so the job should be tried again later instead of
    /// failing for good. Only a failed lookup is: every other refusal is about the job or the
    /// tenant itself and would be refused again.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::LookupFailed(_))
    }
}

impl fmt::Display for JobRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTenant => f.write_str("job refused: payload has no tenant"),
            Self::InvalidTenant => f.write_str("job refused: payload tenant id is invalid"),
            Self::UnknownTenant(id, _) => write!(f, "job refused: unknown tenant `{id}`"),
            Self::UnservableTenant(id, _) => write!(f, "job refused: tenant `{id}` is not active"),
            Self::LookupFailed(id) => write!(f, "job refused: lookup of tenant `{id}` failed"),
            Self::QueueMismatch => f.write_str("job refused: queue belongs to another tenant"),
        }
    }
}

impl std::error::Error for JobRefusal {}

/// Looks the stamped tenant up and checks it may run work.
///
/// `loader` returns `Ok(Some(tenant))`, `Ok(None)` for an unknown tenant, or `Err`. The loaded
/// tenant must carry the stamped id: a loader that returns another tenant is refused.
///
/// Trust: this turns a tenant id into a [`TenantContext`] (and so a [`TenantScope`]), and the
/// loader is its trusted root (see [`crate::scope`]). It is crate-private; applications reach it
/// through [`run_in_tenant`] or the framework worker, with the application's tenant registry as the
/// loader. Never pass a closure that builds a [`Tenant`] from request or job input: the crate
/// checks the id and the status of what the loader returns, not where its database is.
pub(crate) async fn restore_tenant<F, Fut, E>(
    stamp: &TenantStamp,
    policy: JobPolicy,
    loader: F,
) -> Result<TenantContext, JobRefusal>
where
    F: FnOnce(TenantId) -> Fut,
    Fut: Future<Output = Result<Option<Tenant>, E>>,
{
    let id = stamp.id().clone();
    let (loaded, read) = ReadTime::of(|| loader(id.clone())).await;
    let tenant = loaded
        .map_err(|_| JobRefusal::LookupFailed(id.clone()))?
        .ok_or_else(|| JobRefusal::UnknownTenant(id.clone(), policy.unknown_tenant))?;
    if tenant.id != id {
        return Err(JobRefusal::UnknownTenant(id, policy.unknown_tenant));
    }
    if !tenant.status.is_servable() {
        return Err(JobRefusal::UnservableTenant(id, policy.unservable_tenant));
    }
    Ok(TenantContext::new(std::sync::Arc::new(tenant)).read_at(read))
}

/// Restores the stamped tenant, then runs `job` with that tenant's context. The job body only
/// ever receives the context of its own stamp, so it cannot run in another tenant's context.
pub async fn run_in_tenant<F, Fut, E, J, JFut, T>(
    raw_stamp: Option<&str>,
    policy: JobPolicy,
    loader: F,
    job: J,
) -> Result<T, JobRefusal>
where
    F: FnOnce(TenantId) -> Fut,
    Fut: Future<Output = Result<Option<Tenant>, E>>,
    J: FnOnce(TenantContext) -> JFut,
    JFut: Future<Output = T>,
{
    let stamp = TenantStamp::from_payload(raw_stamp)?;
    let context = restore_tenant(&stamp, policy, loader).await?;
    Ok(job(context).await)
}
