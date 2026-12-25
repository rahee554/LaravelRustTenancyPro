use laravel::context::get_hidden;
use laravel::db;

use super::*;
use crate::queue::TENANT_MARKER;

#[laravel::test]
async fn each_task_sees_only_its_own_tenant_with_several_at_once() {
    let fixture = Fixture::new(&SIX, 10);
    fixture
        .application(|_| {})
        .scope(async || {
            let gauge = Arc::new(Gauge {
                want: 4,
                ..Gauge::default()
            });
            let report = every(&fixture)
                .concurrency(4)
                .chunk_size(2)
                .run(|run| read_twice(run, Arc::clone(&gauge)))
                .await
                .unwrap();
            assert_eq!(report.succeeded(), 6, "{report:?}");
            for outcome in &report.outcomes {
                let own = outcome.tenant.as_str().to_owned();
                assert_eq!(outcome.output, [own.clone(), own]);
            }
            assert_eq!(gauge.most.load(Ordering::SeqCst), 4);
            assert_eq!(fixture.pools.stats().leases, 0);
        })
        .await;
}

/// A handler may take the default connection before its `async` block. It must be the tenant's.
#[laravel::test]
async fn code_before_the_task_future_is_on_the_tenant_connection_too() {
    let fixture = Fixture::new(&["a", "b"], 10);
    let application = fixture.application(|_| {});
    let inner = application.clone();
    application
        .scope(async || {
            for with_application in [false, true] {
                let mut every = every(&fixture);
                if with_application {
                    every = every.with_application(inner.clone());
                }
                let report = every
                    .run(|run| {
                        let name = db::manager().default_connection_name();
                        assert!(nested::in_task(), "the mark covers this part too");
                        async move {
                            assert_eq!(name, run.connection_name());
                            Ok(())
                        }
                    })
                    .await
                    .unwrap();
                assert_eq!(report.succeeded(), 2, "{report:?}");
            }
        })
        .await;
}

#[laravel::test]
async fn never_leases_more_pools_than_the_budget_holds() {
    let fixture = Fixture::new(&SIX, 2);
    fixture
        .application(|_| {})
        .scope(async || {
            let gauge = Arc::new(Gauge {
                want: 2,
                ..Gauge::default()
            });
            let pools = fixture.pools.clone();
            let report = every(&fixture)
                .concurrency(8)
                .run(|run| {
                    assert!(pools.stats().leases <= 2);
                    read_twice(run, Arc::clone(&gauge))
                })
                .await
                .unwrap();
            assert_eq!(report.succeeded(), 6, "{report:?}");
            assert_eq!(gauge.most.load(Ordering::SeqCst), 2);
        })
        .await;
}

#[laravel::test]
async fn with_the_application_each_task_carries_its_own_marker() {
    let fixture = Fixture::new(&SIX, 10);
    let application = fixture.application(|_| {});
    let inner = application.clone();
    application
        .scope(async || {
            let gauge = Arc::new(Gauge::default());
            let report = every(&fixture)
                .with_application(inner)
                .concurrency(3)
                .run(|run| {
                    let gauge = Arc::clone(&gauge);
                    async move {
                        gauge.hold().await;
                        run.line(get_hidden::<String>(TENANT_MARKER).unwrap_or_default());
                        run.line(owners().await?);
                        Ok(())
                    }
                })
                .await
                .unwrap();
            for outcome in &report.outcomes {
                let own = outcome.tenant.as_str().to_owned();
                assert_eq!(outcome.output, [own.clone(), own]);
            }
            assert_eq!(report.succeeded(), 6, "{report:?}");
            assert_eq!(get_hidden::<String>(TENANT_MARKER), None);
        })
        .await;
}

#[laravel::test]
async fn a_run_inside_a_task_is_refused_with_and_without_the_application() {
    let fixture = Fixture::new(&["a", "b"], 10);
    let application = fixture.application(|_| {});
    let inner = application.clone();
    application
        .scope(async || {
            for with_application in [false, true] {
                let mut outer = every(&fixture);
                if with_application {
                    outer = outer.with_application(inner.clone());
                }
                let fixture = &fixture;
                let report = outer
                    .run(|_| async move {
                        match every(fixture).run(|_| async { Ok(()) }).await {
                            Err(f) if *f.error() == RunError::InsideTenant => Ok(()),
                            _ => Err(TaskFailure::new("the nested run was not refused")),
                        }
                    })
                    .await
                    .unwrap();
                assert_eq!(report.succeeded(), 2, "{report:?}");
            }
            // The mark is gone again.
            every(&fixture).run(|_| async { Ok(()) }).await.unwrap();
        })
        .await;
}
