//! The framework's store, seen by one segment at a time.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use laravel::config::workflow::StoreConfig;
use laravel::container::Container;
use laravel::db::DatabaseManager;
use laravel::time::Timestamp;
use laravel::workflow::store::{
    Claim, Created, Delivery, Entry, Filter, Lease, NewRun, Outcome, RunRecord, Store, Waited,
};
use laravel::workflow::{RunId, StoreDefinition};
use laravel_workflow::workflow::{Drivers, DriversInternals as _, ErasedStore, Manager};

use super::Wraps;
use super::segment::Segment;
use crate::queue::TenantJobRuntime;
use crate::tenant::TenantId;

/// The run attribute that names a tenant's run, so lists can be narrowed to one tenant.
const TENANT_ATTRIBUTE: &str = "tenant";

pub(super) struct TenantStore {
    inner: Arc<dyn ErasedStore>,
    app: Container,
}

/// The driver's factory: builds the framework's own store and wraps it.
pub(super) async fn build(
    app: Container,
    definition: StoreDefinition,
) -> laravel::Result<TenantStore> {
    let Wraps(wraps) = definition.settings::<Wraps>()?.clone();
    let mut only = app.config().clone();
    match only.workflow.stores.get(&wraps) {
        Some(StoreConfig::Memory) => {}
        Some(StoreConfig::Database(store)) => {
            // Without a connection the runs of a tenant request land in the tenant database.
            let central = store.connection.as_deref();
            if central.is_none_or(|name| name.starts_with("tenant:")) {
                return Err(laravel::Error::msg(
                    "workflows: set DB_WORKFLOW_CONNECTION to the central database connection",
                ));
            }
            app.resolve::<DatabaseManager>().await?;
        }
        _ => {
            return Err(laravel::Error::msg(
                "workflows: only a `database` or `memory` store can be tenant-aware",
            ));
        }
    }
    only.workflow.stores.retain(|name, _| *name == wraps);
    only.workflow.default = wraps;
    let factories = Drivers::default()
        .register(&only)
        .map_err(laravel::Error::msg)?;
    let inner = Manager::new(&only.workflow, factories, app.clone()).store()?;
    Ok(TenantStore { inner, app })
}

/// Puts the tenant's attribute on a run, replacing anything the application put under that name.
fn label(attributes: &mut BTreeMap<String, String>, id: &TenantId) {
    // MySQL compares attribute names without case, so `Tenant` would collide.
    attributes.retain(|name, _| !name.eq_ignore_ascii_case(TENANT_ATTRIBUTE));
    attributes.insert(TENANT_ATTRIBUTE.to_owned(), id.as_str().to_owned());
}

/// What an advance of a tenant's run may do.
enum Standing {
    Active,
    Stopped,
    Gone,
}

impl TenantStore {
    async fn standing(&self, id: &TenantId) -> laravel::Result<Standing> {
        let runtime = self.app.resolve::<TenantJobRuntime>().await.map_err(|_| {
            laravel::Error::msg("workflows: the tenant job runtime is not registered")
        })?;
        let loaded = runtime.loader().load(id).await.map_err(|error| {
            laravel::report(laravel::Error::msg(error.to_string()));
            laravel::Error::msg("workflows: the tenant could not be loaded")
        })?;
        Ok(match loaded {
            None => Standing::Gone,
            Some(tenant) if tenant.id == *id && tenant.status.is_servable() => Standing::Active,
            Some(_) => Standing::Stopped,
        })
    }

    async fn visible(&self, id: RunId) -> laravel::Result<bool> {
        let caller = Segment::of_caller()?;
        if caller == Segment::Central {
            return Ok(true);
        }
        let run = self.inner.find(id).await?;
        Ok(run.is_some_and(|run| caller.sees(&run.context)))
    }

    fn seen(runs: Vec<RunRecord>, caller: &Segment) -> Vec<RunRecord> {
        runs.into_iter()
            .filter(|run| caller.sees(&run.context))
            .collect()
    }
}

impl Store for TenantStore {
    async fn create(&self, mut run: NewRun) -> laravel::Result<Created> {
        let caller = Segment::of_caller()?;
        // The row's values decide, because every later advance restores exactly them.
        let owner = Segment::of_run(&run.context).map_err(laravel::Error::msg)?;
        if caller != Segment::Central && caller != owner {
            return Err(laravel::Error::msg(
                "workflows: the run does not belong to the calling tenant",
            ));
        }
        run.unique = run.unique.map(|key| owner.apply(&key));
        for token in &mut run.tokens {
            *token = owner.apply(token);
        }
        if let Segment::Tenant(id) = &owner {
            label(&mut run.attributes, id);
        }
        Ok(match self.inner.create(run).await? {
            Created::Taken {
                token,
                owner: holder,
            } => Created::Taken {
                token: owner.strip(&token),
                owner: holder,
            },
            other => other,
        })
    }

    // Workers claim runs, so this is not narrowed to the caller. It checks the run's tenant.
    async fn claim(&self, id: RunId, lease: Duration) -> laravel::Result<Claim> {
        let Some(run) = self.inner.find(id).await? else {
            return Ok(Claim::Ended);
        };
        if !run.status.has_ended()
            && let Segment::Tenant(tenant) =
                Segment::of_run(&run.context).map_err(laravel::Error::msg)?
        {
            match self.standing(&tenant).await? {
                Standing::Active => {}
                // The framework tries again in ten seconds, so the run goes on once reactivated.
                Standing::Stopped => return Ok(Claim::Held),
                Standing::Gone => {
                    let reason = "the tenant no longer exists".to_owned();
                    self.inner
                        .cancel(id, Some(reason), Timestamp::now())
                        .await?;
                    return Ok(Claim::Ended);
                }
            }
        }
        self.inner.claim(id, lease).await
    }

    async fn record(&self, id: RunId, lease: &Lease, entry: Entry) -> laravel::Result<bool> {
        self.inner.record(id, lease, entry).await
    }

    async fn wait(
        &self,
        id: RunId,
        lease: &Lease,
        token: &str,
        number: u32,
    ) -> laravel::Result<Waited> {
        let token = Segment::of_caller()?.apply(token);
        self.inner.wait(id, lease, &token, number).await
    }

    async fn stop_waiting(&self, id: RunId, lease: &Lease, token: &str) -> laravel::Result<bool> {
        let token = Segment::of_caller()?.apply(token);
        self.inner.stop_waiting(id, lease, &token).await
    }

    async fn resume(&self, token: &str, value: String) -> laravel::Result<Delivery> {
        let token = Segment::of_caller()?.apply(token);
        self.inner.resume(&token, value).await
    }

    async fn waiting(&self, token: &str) -> laravel::Result<Option<RunId>> {
        let token = Segment::of_caller()?.apply(token);
        self.inner.waiting(&token).await
    }

    async fn set_attributes(
        &self,
        id: RunId,
        lease: &Lease,
        mut attributes: BTreeMap<String, String>,
    ) -> laravel::Result<bool> {
        if let Some(run) = self.inner.find(id).await?
            && let Ok(Segment::Tenant(tenant)) = Segment::of_run(&run.context)
        {
            label(&mut attributes, &tenant);
        }
        self.inner.set_attributes(id, lease, attributes).await
    }

    async fn renew(&self, id: RunId, lease: &Lease, duration: Duration) -> laravel::Result<bool> {
        self.inner.renew(id, lease, duration).await
    }

    async fn release(
        &self,
        id: RunId,
        lease: &Lease,
        outcome: Outcome,
        now: Timestamp,
    ) -> laravel::Result<bool> {
        self.inner.release(id, lease, outcome, now).await
    }

    async fn find(&self, id: RunId) -> laravel::Result<Option<RunRecord>> {
        let caller = Segment::of_caller()?;
        let run = self.inner.find(id).await?;
        Ok(run.filter(|run| caller.sees(&run.context)))
    }

    async fn entries(&self, id: RunId) -> laravel::Result<Vec<Entry>> {
        if !self.visible(id).await? {
            return Ok(Vec::new());
        }
        self.inner.entries(id).await
    }

    async fn list(&self, mut filter: Filter) -> laravel::Result<Vec<RunRecord>> {
        let caller = Segment::of_caller()?;
        if let Segment::Tenant(id) = &caller {
            // Narrow in the store, so the limit counts this tenant's runs.
            label(&mut filter.attributes, id);
        }
        Ok(Self::seen(self.inner.list(filter).await?, &caller))
    }

    async fn cancel(
        &self,
        id: RunId,
        reason: Option<String>,
        now: Timestamp,
    ) -> laravel::Result<bool> {
        if !self.visible(id).await? {
            return Ok(false);
        }
        self.inner.cancel(id, reason, now).await
    }

    async fn retry(&self, id: RunId, now: Timestamp) -> laravel::Result<bool> {
        if !self.visible(id).await? {
            return Ok(false);
        }
        self.inner.retry(id, now).await
    }

    async fn overdue(&self, now: Timestamp) -> laravel::Result<Vec<RunRecord>> {
        let caller = Segment::of_caller()?;
        Ok(Self::seen(self.inner.overdue(now).await?, &caller))
    }

    async fn prune(&self, before: Timestamp) -> laravel::Result<u64> {
        if Segment::of_caller()? != Segment::Central {
            return Err(laravel::Error::msg(
                "workflows: only central code prunes runs, which removes every tenant's",
            ));
        }
        self.inner.prune(before).await
    }
}
