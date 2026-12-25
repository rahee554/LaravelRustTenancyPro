//! `within_tenant` from commands and from a job's `failed` hook: every refusal, and every way in
//! which the work can end.

use std::cell::Cell;
use std::future::poll_fn;
use std::panic::AssertUnwindSafe;
use std::sync::Mutex;
use std::task::Poll;

use futures_util::FutureExt as _;
use laravel::context::add_hidden;
use laravel::queue::{IntoMiddleware, Queueable, job};

use super::spawned::application;
use super::*;
use crate::middleware::TenantContext;
use crate::queue::TenantJob;
use crate::run_each::fixtures::{Fixture, owners};
use crate::run_each::{RunEach, SqlTenantSource};
use crate::tenant::TenantStatus;

#[laravel::test]
async fn work_reads_its_own_tenant_and_the_caller_stays_central() {
    let fixture = Fixture::new(&["a", "b"], 1);
    application(&fixture)
        .scope(async || {
            for tenant in ["a", "b", "a"] {
                let found = within_tenant(&id(tenant), |context| {
                    // Before the first `.await` the work is in the tenant too.
                    let first = seen();
                    async move { (context.tenant().id.to_string(), first, owners().await) }
                })
                .await;
                let (named, first, rows) = found.unwrap();
                assert_eq!((named.as_str(), rows.unwrap().as_str()), (tenant, tenant));
                assert_eq!(first, in_tenant(tenant));
                assert_eq!(seen(), central());
                assert_eq!(laravel::context::get::<String>("tenant"), None);
            }
        })
        .await;
}

#[derive(Clone, Copy, Debug)]
enum End {
    Returned,
    Failed,
    Panicked,
    Cancelled,
}

/// Runs work in tenant `a` that ends as `end` says.
async fn finish_as(end: End) {
    let tenant = id("a");
    let started = &Cell::new(false);
    let work = within_tenant(&tenant, |_| async move {
        started.set(true);
        assert_eq!(seen(), in_tenant("a"));
        match end {
            End::Returned => Ok(()),
            End::Failed => Err("failed"),
            End::Panicked => panic!("the work of this test panics"),
            End::Cancelled => std::future::pending().await,
        }
    });
    let mut work = Box::pin(AssertUnwindSafe(work).catch_unwind());
    // Four polls are enough for the steps before the work; the fixture answers at once.
    let mut polls = 0;
    let ended = poll_fn(|cx| match work.as_mut().poll(cx) {
        Poll::Ready(result) => Poll::Ready(Some(result)),
        Poll::Pending if polls == 4 => Poll::Ready(None),
        Poll::Pending => {
            polls += 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
    assert!(started.get(), "{end:?}");
    match end {
        End::Returned => assert_eq!(ended.unwrap().unwrap(), Ok(Ok(()))),
        End::Failed => assert_eq!(ended.unwrap().unwrap(), Ok(Err("failed"))),
        End::Panicked => assert!(ended.unwrap().is_err()),
        End::Cancelled => assert!(ended.is_none()),
    }
}

#[laravel::test]
async fn the_caller_is_unchanged_however_the_work_ends() {
    let fixture = Fixture::new(&["a"], 1);
    application(&fixture)
        .scope(async || {
            for end in [End::Returned, End::Failed, End::Panicked, End::Cancelled] {
                finish_as(end).await;
                assert_eq!(seen(), central(), "{end:?}");
                assert_eq!(fixture.pools.stats().leases, 0, "{end:?}");

                // From inside the same tenant, where the caller has a marker to keep.
                let after = within_tenant(&id("a"), |_| async move {
                    finish_as(end).await;
                    (seen(), current_tenant())
                })
                .await;
                assert_eq!(after, Ok((in_tenant("a"), Ok(id("a")))), "{end:?}");
                assert_eq!(fixture.pools.stats().leases, 0, "{end:?}");
            }
        })
        .await;
}

/// Work of a call that is refused.
async fn never(_: TenantContext) {
    panic!("refused work must not run");
}

#[laravel::test]
async fn every_refusal_comes_before_the_work_and_holds_no_pool() {
    let fixture = Fixture::with_status(
        &[
            ("a", TenantStatus::Active),
            ("off", TenantStatus::Inactive),
            ("sus", TenantStatus::Suspended),
            ("blo", TenantStatus::Blocked),
        ],
        2,
    );
    application(&fixture)
        .scope(async || {
            for tenant in ["off", "sus", "blo"] {
                let refused = within_tenant(&id(tenant), never).await;
                assert_eq!(refused, Err(NoTenant::NotServable(id(tenant))));
            }
            let refused = within_tenant(&id("nobody"), never).await;
            assert_eq!(refused, Err(NoTenant::Unknown(id("nobody"))));
            assert_eq!(fixture.pools.stats().open_pools, 0);

            let nested = within_tenant(&id("a"), |_| async {
                let refused = within_tenant(&id("off"), never).await;
                // Going over all tenants is central work.
                let every = RunEach::new(
                    fixture.runtime.clone(),
                    std::sync::Arc::new(SqlTenantSource::new("central")),
                );
                (refused, every.run(|_| async { Ok(()) }).await.is_err())
            })
            .await;
            assert_eq!(nested, Ok((Err(NoTenant::Conflict), true)));
        })
        .await;

    let refused = within_tenant(&id("a"), never).await;
    assert_eq!(refused, Err(NoTenant::OutsideApplication));
    fixture
        .application(|_| {})
        .scope(async || {
            let refused = within_tenant(&id("a"), never).await;
            assert!(matches!(refused, Err(NoTenant::Unavailable(_))));
        })
        .await;
}

/// What the `failed` hook saw: before it entered the tenant, and in it.
static HOOK: Mutex<Vec<String>> = Mutex::new(Vec::new());

#[derive(Queueable)]
struct AlwaysFails {
    n: u32,
}

#[job]
impl AlwaysFails {
    fn middleware(&self) -> impl IntoMiddleware {
        TenantJob
    }

    async fn handle(self) -> laravel::Result<()> {
        Err(laravel::Error::msg(format!("job {} fails", self.n)))
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        let outside = db::manager().default_connection_name();
        let tenant = marked_tenant()?;
        let inside = within_tenant(&tenant, |_| owners()).await??;
        HOOK.lock().unwrap().extend([outside, inside]);
        Ok(())
    }
}

#[laravel::test]
async fn a_failed_hook_reaches_the_tenant_of_its_job() {
    let fixture = Fixture::new(&["a", "b"], 2);
    application(&fixture)
        .scope(async || {
            add_hidden(TENANT_MARKER, "b");
            let error = laravel::queue::dispatch_sync(AlwaysFails { n: 1 }).await;
            assert!(error.is_err());
        })
        .await;
    assert_eq!(*HOOK.lock().unwrap(), ["central", "b"]);
}
