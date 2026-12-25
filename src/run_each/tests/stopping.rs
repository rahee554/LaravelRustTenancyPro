use std::sync::Mutex;

use super::*;

#[laravel::test]
async fn stop_on_failure_starts_no_new_tenant() {
    let fixture = Fixture::new(&["a", "b", "c", "d", "e"], 10);
    fixture
        .application(|_| {})
        .scope(async || {
            let calls = AtomicUsize::new(0);
            let fail = |_run: TenantRun| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Err(TaskFailure::new("no")) }
            };
            let report = every(&fixture)
                .chunk_size(2)
                .stop_on_failure(true)
                .run(&fail)
                .await
                .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert_eq!(report.stopped, Some(StopReason::Failure));
            let not_started = Some(&TenantResult::Skipped(SkipReason::NotStarted));
            assert_eq!(report.result_of("b"), not_started);
            assert_eq!(report.result_of("c"), None, "its page was not read");

            // Named tenants are all reported.
            let report = every(&fixture)
                .only(["c", "d", "e"].map(id))
                .chunk_size(1)
                .stop_on_failure(true)
                .run(&fail)
                .await
                .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            assert_eq!(report.result_of("d"), not_started);
            assert_eq!(report.result_of("e"), not_started);
        })
        .await;
}

#[laravel::test]
async fn cancelling_finishes_what_runs_and_starts_nothing_more() {
    let fixture = Fixture::new(&SIX, 10);
    fixture
        .application(|_| {})
        .scope(async || {
            let token = CancelToken::default();
            let events = Arc::new(Mutex::new(Vec::new()));
            let seen = Arc::clone(&events);
            let report = every(&fixture)
                .concurrency(2)
                .chunk_size(3)
                .cancel_token(token.clone())
                .on_progress(move |event| seen.lock().unwrap().push(event.clone()))
                .run(|_| {
                    let token = token.clone();
                    async move {
                        token.cancel();
                        laravel::task::sleep(Duration::from_millis(20)).await;
                        Ok(())
                    }
                })
                .await
                .unwrap();
            // `a` and `b` were both taken up before either task ran; both finish, `c` never starts.
            assert_eq!(report.stopped, Some(StopReason::Cancelled));
            assert_eq!(report.succeeded(), 2, "{report:?}");
            assert_eq!(report.skipped(), 1, "the rest of the page: {report:?}");
            let not_started = Some(&TenantResult::Skipped(SkipReason::NotStarted));
            assert_eq!(report.result_of("c"), not_started);
            assert_eq!(report.result_of("d"), None, "its page was not read");
            let events = events.lock().unwrap();
            assert_eq!(events[0], RunEvent::Started(id("a")));
            assert_eq!(events.len(), 5);
        })
        .await;
}

#[laravel::test]
async fn stop_on_failure_with_several_at_once_finishes_what_runs() {
    let fixture = Fixture::new(&["a", "b", "c", "d", "e"], 10);
    fixture
        .application(|_| {})
        .scope(async || {
            let calls = AtomicUsize::new(0);
            let report = every(&fixture)
                .concurrency(2)
                .stop_on_failure(true)
                .run(|run| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if run.scope().tenant_id().as_str() == "a" {
                            return Err(TaskFailure::new("no"));
                        }
                        laravel::task::sleep(Duration::from_millis(200)).await;
                        Ok(())
                    }
                })
                .await
                .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            assert_eq!(report.result_of("b"), Some(&TenantResult::Ok));
            assert_eq!(
                (report.succeeded(), report.failed(), report.skipped()),
                (1, 1, 3)
            );
        })
        .await;
}
