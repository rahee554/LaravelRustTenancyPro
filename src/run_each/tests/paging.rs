//! Pages that fail part way, and pages that wait for a running task.

use std::sync::atomic::AtomicBool;

use super::*;
use crate::backend::{BackendResult, BoxFuture};
use crate::maintenance::{
    MaintenanceScope, MaintenanceSnapshot, MaintenanceState, MaintenanceStore,
};

#[laravel::test]
async fn a_page_that_fails_keeps_what_was_done() {
    let fixture = Fixture::new(&["a"], 10);
    fixture
        .application(|_| {})
        .scope(async || {
            // The second page cannot be read, or holds an id that is none.
            for second in [None, Some(vec!["Bad.Id"])] {
                let source = Arc::new(Paged(vec![Some(vec!["a"]), second]));
                let failure = RunEach::new(fixture.runtime.clone(), source)
                    .run(|run| async move {
                        run.line("done");
                        Ok(())
                    })
                    .await
                    .unwrap_err();
                assert_eq!(*failure.error(), RunError::Source);
                assert_eq!(failure.report().result_of("a"), Some(&TenantResult::Ok));
                assert_eq!(failure.report().outcomes[0].output, ["done"]);
                let shown = format!("{failure:?} {failure}");
                assert!(!shown.contains("hunter2"), "{shown}");
            }
        })
        .await;
}

/// Set by the first task. The second read waits for it, and fails when it does not come.
#[derive(Default)]
struct Gate {
    open: AtomicBool,
    reads: AtomicUsize,
}

impl Gate {
    async fn pass_second(&self) -> BackendResult<()> {
        if self.reads.fetch_add(1, Ordering::SeqCst) != 1 {
            return Ok(());
        }
        for _ in 0..500 {
            if self.open.load(Ordering::SeqCst) {
                return Ok(());
            }
            laravel::task::sleep(Duration::from_millis(10)).await;
        }
        Err(crate::backend::BackendError::new(
            "the running task was not polled",
        ))
    }
}

struct Gated(Arc<Gate>);

impl TenantSource for Gated {
    fn page<'a>(
        &'a self,
        after: Option<&'a str>,
        _limit: usize,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>> {
        Box::pin(async move {
            self.0.pass_second().await?;
            Ok(match after {
                None => vec!["a".to_owned()],
                Some("a") => vec!["b".to_owned()],
                Some(_) => Vec::new(),
            })
        })
    }
}

impl MaintenanceStore for Gated {
    fn load(&self) -> BoxFuture<'_, BackendResult<MaintenanceSnapshot>> {
        Box::pin(async move {
            self.0.pass_second().await?;
            Ok(MaintenanceSnapshot::default())
        })
    }

    fn put<'a>(
        &'a self,
        _scope: &'a MaintenanceScope,
        _state: &'a MaintenanceState,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Ok(()) })
    }

    fn remove<'a>(&'a self, _scope: &'a MaintenanceScope) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async { Ok(false) })
    }
}

#[laravel::test]
async fn running_tasks_go_on_while_a_page_or_maintenance_is_read() {
    let fixture = Fixture::new(&["a", "b"], 10);
    fixture
        .application(|_| {})
        .scope(async || {
            for gate_the_store in [false, true] {
                let gate = Arc::new(Gate::default());
                let run = if gate_the_store {
                    every(&fixture).with_maintenance(Arc::new(Gated(Arc::clone(&gate))))
                } else {
                    RunEach::new(fixture.runtime.clone(), Arc::new(Gated(Arc::clone(&gate))))
                };
                let report = run
                    .concurrency(2)
                    .chunk_size(1)
                    .run(|_| {
                        let gate = Arc::clone(&gate);
                        async move {
                            laravel::task::sleep(Duration::from_millis(20)).await;
                            gate.open.store(true, Ordering::SeqCst);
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
