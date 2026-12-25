use laravel::context::{add_hidden, get_hidden};
use laravel::db;

use super::*;
use crate::maintenance::{MaintenanceScope, MaintenanceState, MemoryMaintenanceStore};
use crate::pool::tests::{RecordingSink, tenant};
use crate::queue::TENANT_MARKER;
use crate::tenant::TenantStatus;

#[laravel::test]
async fn a_failure_or_a_panic_is_that_tenants_and_the_context_is_restored() {
    let fixture = Fixture::new(&["a", "b", "c", "d"], 10);
    fixture
        .application(|_| {})
        .scope(async || {
            let report = every(&fixture)
                .concurrency(2)
                .run(|run| async move {
                    match run.scope().tenant_id().as_str() {
                        "a" => {
                            let conn = db::default_connection()?;
                            conn.query("SELECT secret FROM missing").select().await?;
                            Ok(())
                        }
                        "b" => panic!("password=hunter2"),
                        "c" => Err(TaskFailure::new("quota\nreached")),
                        _ => Ok(()),
                    }
                })
                .await
                .unwrap();
            let failed = |text: &str| Some(TenantResult::Failed(text.to_owned()));
            assert_eq!(report.result_of("a").cloned(), failed("the task failed"));
            assert_eq!(report.result_of("b").cloned(), failed("the task panicked"));
            assert_eq!(report.result_of("c").cloned(), failed("quota reached"));
            assert_eq!(report.result_of("d"), Some(&TenantResult::Ok));
            assert_eq!(report.stopped, None);
            assert!(!format!("{report:?}").contains("hunter2"));
            assert_eq!(db::manager().default_connection_name(), "central");
            assert_eq!(get_hidden::<String>(TENANT_MARKER), None);
            assert_eq!(fixture.pools.stats().leases, 0);
        })
        .await;
}

#[laravel::test]
async fn tenants_that_are_not_active_or_in_maintenance_are_reported_as_skipped() {
    let fixture = Fixture::with_status(
        &[
            ("ok", TenantStatus::Active),
            ("off", TenantStatus::Inactive),
            ("sus", TenantStatus::Suspended),
            ("blk", TenantStatus::Blocked),
            ("mnt", TenantStatus::Active),
        ],
        10,
    );
    fixture
        .application(|_| {})
        .scope(async || {
            let store = Arc::new(MemoryMaintenanceStore::new());
            let state = MaintenanceState::new(None, None, 1).unwrap();
            store
                .put(&MaintenanceScope::Tenant(id("mnt")), &state)
                .await
                .unwrap();
            let report = every(&fixture)
                .with_maintenance(store.clone())
                .run(|run| async move {
                    assert_eq!(run.scope().tenant_id().as_str(), "ok");
                    Ok(())
                })
                .await
                .unwrap();
            let skipped = |r| Some(TenantResult::Skipped(r));
            assert_eq!(
                report.result_of("off").cloned(),
                skipped(SkipReason::Inactive)
            );
            assert_eq!(
                report.result_of("sus").cloned(),
                skipped(SkipReason::Suspended)
            );
            assert_eq!(
                report.result_of("blk").cloned(),
                skipped(SkipReason::Blocked)
            );
            assert_eq!(
                report.result_of("mnt").cloned(),
                skipped(SkipReason::Maintenance)
            );
            assert_eq!((report.succeeded(), report.skipped()), (1, 4));

            store.set_failing(true);
            let error = every(&fixture)
                .with_maintenance(store.clone())
                .run(|_| async { panic!("must not run") })
                .await
                .unwrap_err();
            assert_eq!(*error.error(), RunError::Maintenance);
        })
        .await;
}

#[laravel::test]
async fn an_unknown_tenant_or_a_tenant_context_refuses_the_whole_run() {
    let fixture = Fixture::new(&["a"], 10);
    fixture
        .application(|_| {})
        .scope(async || {
            let calls = AtomicUsize::new(0);
            let count = |_run: TenantRun| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(()) }
            };
            let error = every(&fixture)
                .only(["a", "nobody"].map(id))
                .run(&count)
                .await
                .unwrap_err();
            assert_eq!(*error.error(), RunError::UnknownTenant(id("nobody")));

            add_hidden(TENANT_MARKER, "a");
            let error = every(&fixture).run(&count).await.unwrap_err();
            assert_eq!(*error.error(), RunError::InsideTenant);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
}

#[laravel::test]
async fn a_listed_tenant_the_loader_does_not_know_fails_alone() {
    let fixture = Fixture::new(&["a"], 10);
    fixture
        .application(|_| {})
        .scope(async || {
            let source = Arc::new(Paged(vec![Some(vec!["ghost", "a"])]));
            let report = RunEach::new(fixture.runtime.clone(), source)
                .run(|_| async { Ok(()) })
                .await
                .unwrap();
            let unknown = TenantResult::Failed("unknown tenant".into());
            assert_eq!(report.result_of("ghost"), Some(&unknown));
            assert_eq!(report.result_of("a"), Some(&TenantResult::Ok));
        })
        .await;
}

#[laravel::test]
async fn a_full_budget_is_waited_for() {
    let fixture = Fixture::new(&["a"], 1);
    fixture
        .application(|_| {})
        .scope(async || {
            // Other work holds the only pool, then lets it go.
            let sink = RecordingSink::default();
            let held = fixture.pools.acquire(&tenant("other"), &sink).unwrap();
            let run = every(&fixture);
            let release = async {
                laravel::task::sleep(Duration::from_millis(200)).await;
                drop(held);
            };
            let task = |_: TenantRun| async { Ok(()) };
            let (report, ()) = futures_util::future::join(run.run(task), release).await;
            assert_eq!(report.unwrap().succeeded(), 1);
        })
        .await;
}

#[laravel::test]
async fn a_budget_that_stays_full_fails_the_tenant() {
    let fixture = Fixture::new(&["a"], 1);
    fixture
        .application(|_| {})
        .scope(async || {
            let sink = RecordingSink::default();
            let _held = fixture.pools.acquire(&tenant("other"), &sink).unwrap();
            let report = every(&fixture).run(|_| async { Ok(()) }).await.unwrap();
            let busy = TenantResult::Failed("tenant connections are busy".into());
            assert_eq!(report.result_of("a"), Some(&busy));
        })
        .await;
}
