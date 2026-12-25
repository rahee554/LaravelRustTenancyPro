//! The tenant moves to another database while its record is being read, so the first record is of
//! the old one: it is read again, and only the new database is opened.

use std::sync::Mutex;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, ReadTime};
use crate::queue::{OUTDATED, TenantJobRuntime, TenantLoader};
use crate::tenancy::{NoTenant, within_tenant};
use crate::tenant::{Tenant, TenantStatus};

/// Tenant `a`, which has moved to the database of `b`; the other tenants stay where they are. The first `stale` loads still answer with the
/// old record, while other work of this process reads the new one.
struct Moving {
    pools: PoolBudget,
    stale: usize,
    then: TenantStatus,
    calls: AtomicUsize,
}

impl TenantLoader for Moving {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            if id.as_str() != "a" {
                return Ok(Some(tenant(id.as_str())));
            }
            let mut new = tenant("a");
            new.database = tenant("b").database;
            new.status = self.then;
            if self.calls.fetch_add(1, Ordering::SeqCst) < self.stale {
                self.pools.admit(&new, ReadTime::now()).unwrap();
                return Ok(Some(tenant("a")));
            }
            Ok(Some(new))
        })
    }
}

fn moving(fixture: &Fixture, stale: usize, then: TenantStatus) -> (Arc<Moving>, TenantJobRuntime) {
    let loader = Arc::new(Moving {
        pools: fixture.pools.clone(),
        stale,
        then,
        calls: AtomicUsize::new(0),
    });
    (loader.clone(), fixture.runtime_with(loader))
}

/// The result for `a`, and what its work read.
async fn run_a(runtime: TenantJobRuntime) -> (TenantResult, Vec<String>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let source = Arc::new(Paged(vec![Some(vec!["a"])]));
    let report = RunEach::new(runtime, source)
        .run(|_| {
            let seen = seen.clone();
            async move {
                let rows = owners().await?;
                seen.lock().unwrap().push(rows);
                Ok(())
            }
        })
        .await
        .unwrap();
    let seen = seen.lock().unwrap().clone();
    (report.result_of("a").unwrap().clone(), seen)
}

#[laravel::test]
async fn a_tenant_that_moves_while_it_is_loaded_is_loaded_again() {
    let fixture = Fixture::new(&["a", "b"], 2);
    let (loader, runtime) = moving(&fixture, 2, TenantStatus::Active);
    fixture
        .application(|_| {})
        .scope(async || {
            assert_eq!(run_a(runtime).await, (TenantResult::Ok, vec!["b".into()]));
            assert_eq!(loader.calls.load(Ordering::SeqCst), 3);
        })
        .await;
}

#[laravel::test]
async fn within_tenant_loads_a_moving_tenant_again_too() {
    let fixture = Fixture::new(&["a", "b"], 2);
    let (loader, runtime) = moving(&fixture, 1, TenantStatus::Active);
    fixture
        .application(|app| {
            app.instance(runtime);
        })
        .scope(async || {
            let a = id("a");
            let work = within_tenant(&a, |context| async move {
                let name = context.tenant().database.name.as_str().to_owned();
                (name, owners().await.unwrap())
            });
            assert_eq!(work.await.unwrap(), ("tenant_b".into(), "b".into()));
            assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
        })
        .await;
}

/// The checks of the first load hold for the next ones: the tenant is skipped as if it had been
/// suspended before the run, so a run that stops on a failure goes on with the next tenant.
#[laravel::test]
async fn a_tenant_suspended_while_it_moves_is_skipped() {
    for (then, reason) in [
        (TenantStatus::Suspended, SkipReason::Suspended),
        (TenantStatus::Inactive, SkipReason::Inactive),
        (TenantStatus::Blocked, SkipReason::Blocked),
    ] {
        let fixture = Fixture::new(&["a", "c"], 2);
        let (loader, runtime) = moving(&fixture, 1, then);
        fixture
            .application(|_| {})
            .scope(async || {
                let source = Arc::new(Paged(vec![Some(vec!["a", "c"])]));
                let report = RunEach::new(runtime, source)
                    .concurrency(1)
                    .stop_on_failure(true)
                    .run(|run| async move {
                        run.line(owners().await?);
                        Ok(())
                    })
                    .await
                    .unwrap();
                assert_eq!(report.result_of("a"), Some(&TenantResult::Skipped(reason)));
                assert_eq!(report.result_of("c"), Some(&TenantResult::Ok));
                assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
            })
            .await;
    }
}

#[laravel::test]
async fn within_tenant_says_that_a_moving_tenant_was_suspended() {
    let fixture = Fixture::new(&["a", "b"], 2);
    let (loader, runtime) = moving(&fixture, 1, TenantStatus::Suspended);
    fixture
        .application(|app| {
            app.instance(runtime);
        })
        .scope(async || {
            let a = id("a");
            let refused = within_tenant(&a, |_| async { panic!("the work must not run") });
            assert_eq!(refused.await, Err::<(), _>(NoTenant::NotServable(id("a"))));
            assert_eq!(loader.calls.load(Ordering::SeqCst), 2);
            assert_eq!(fixture.pools.stats().open_pools, 0);
        })
        .await;
}

/// The tries are limited.
#[laravel::test]
async fn a_moving_tenant_is_refused_after_the_last_try() {
    let fixture = Fixture::new(&["a", "b"], 2);
    let (loader, runtime) = moving(&fixture, usize::MAX, TenantStatus::Active);
    fixture
        .application(|_| {})
        .scope(async || {
            let failed = TenantResult::Failed(OUTDATED.to_owned());
            assert_eq!(run_a(runtime).await, (failed, Vec::new()));
            assert_eq!(loader.calls.load(Ordering::SeqCst), 41);
            assert_eq!(fixture.pools.stats().open_pools, 0);
        })
        .await;
}
