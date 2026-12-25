//! The loop of a run: read pages, start tenants, collect outcomes.

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::task::Poll;

use futures_util::stream::{FuturesUnordered, StreamExt};

use super::source::Pages;
use super::{
    RunEach, RunError, RunEvent, RunFailure, RunReport, SkipReason, StopReason, TaskFailure,
    TenantOutcome, TenantResult, TenantRun, nested, one,
};
use crate::maintenance::MaintenanceSnapshot;
use crate::tenant::TenantId;

/// What reading the next page gave.
enum Page {
    Tenants(Vec<TenantId>, MaintenanceSnapshot),
    End,
    /// The run cannot go on. The ids are the ones already listed, so they can be named.
    Broken(RunError, Vec<TenantId>),
}

/// What happened first.
enum Step<'a> {
    Read(Pages<'a>, Page),
    Finished(TenantOutcome),
    Idle,
}

impl RunEach {
    fn emit(&self, event: &RunEvent) {
        if let Some(progress) = &self.progress {
            progress(event);
        }
    }

    /// Runs `task` for each tenant and returns what happened to each.
    ///
    /// # Errors
    ///
    /// [`RunFailure`] when the run cannot go on: it was called inside a tenant, a named tenant is
    /// unknown, or the tenant list or the maintenance entries cannot be read. Running tasks are
    /// finished first, and the failure holds the outcomes so far. It carries no database
    /// message. A task's own failure is not an error of the run.
    pub async fn run<F, Fut>(&self, task: F) -> Result<RunReport, RunFailure>
    where
        F: Fn(TenantRun) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>>,
    {
        self.preflight().await.map_err(RunFailure::before_start)?;
        let capacity = usize::try_from(self.runtime.pool_capacity()).unwrap_or(usize::MAX);
        let limit = self.concurrency.min(capacity.max(1));

        let mut report = RunReport::default();
        let mut pages = Some(Pages::new(
            &*self.source,
            self.only.as_deref(),
            self.chunk_size,
        ));
        let mut reading = None;
        let mut queue: VecDeque<TenantId> = VecDeque::new();
        let mut maintenance = MaintenanceSnapshot::default();
        let mut running = FuturesUnordered::new();
        let mut broken = None;
        let mut more = true;
        loop {
            while broken.is_none() && report.stopped.is_none() && running.len() < limit {
                if self.cancel.is_cancelled() {
                    report.stopped = Some(StopReason::Cancelled);
                    break;
                }
                let Some(id) = queue.pop_front() else {
                    if more && let Some(pages) = pages.take() {
                        reading = Some(Box::pin(self.read_page(pages)));
                    }
                    break;
                };
                let in_maintenance = maintenance.for_tenant(&id).is_some();
                self.emit(&RunEvent::Started(id.clone()));
                running.push(one::run_one(
                    &self.runtime,
                    self.application.as_ref(),
                    id,
                    in_maintenance,
                    &task,
                ));
            }
            // Running tasks are polled while a page is read: one of them may hold the central
            // connection the read is waiting for.
            let step = poll_fn(|cx| {
                if let Some(read) = reading.as_mut()
                    && let Poll::Ready((pages, page)) = read.as_mut().poll(cx)
                {
                    return Poll::Ready(Step::Read(pages, page));
                }
                match running.poll_next_unpin(cx) {
                    Poll::Ready(Some(outcome)) => Poll::Ready(Step::Finished(outcome)),
                    Poll::Ready(None) if reading.is_none() => Poll::Ready(Step::Idle),
                    _ => Poll::Pending,
                }
            })
            .await;
            match step {
                Step::Read(returned, page) => {
                    reading = None;
                    pages = Some(returned);
                    match page {
                        Page::Tenants(ids, snapshot) => {
                            queue.extend(ids);
                            maintenance = snapshot;
                        }
                        Page::End => more = false,
                        Page::Broken(error, listed) => {
                            queue.extend(listed);
                            broken = Some(error);
                        }
                    }
                }
                Step::Finished(outcome) => {
                    if self.stop_on_failure
                        && report.stopped.is_none()
                        && matches!(outcome.result, TenantResult::Failed(_))
                    {
                        report.stopped = Some(StopReason::Failure);
                    }
                    self.emit(&RunEvent::Finished(outcome.clone()));
                    report.outcomes.push(outcome);
                }
                Step::Idle => break,
            }
        }
        // Tenants that were already listed but never started are named, not dropped.
        if report.stopped.is_some() || broken.is_some() {
            let named = pages.iter().flat_map(Pages::remaining_named);
            for tenant in queue.into_iter().chain(named) {
                let outcome = TenantOutcome::skipped(tenant, SkipReason::NotStarted);
                self.emit(&RunEvent::Finished(outcome.clone()));
                report.outcomes.push(outcome);
            }
        }
        match broken {
            Some(error) => Err(RunFailure::new(error, report)),
            None => Ok(report),
        }
    }

    /// What is refused before any tenant starts.
    async fn preflight(&self) -> Result<(), RunError> {
        if nested::inside_tenant() {
            return Err(RunError::InsideTenant);
        }
        for id in self.only.iter().flatten() {
            match self.runtime.loader().load(id).await {
                Ok(Some(tenant)) if tenant.id == *id => {}
                Ok(_) => return Err(RunError::UnknownTenant(id.clone())),
                Err(error) => {
                    laravel::report(laravel::Error::msg(error.to_string()));
                    return Err(RunError::Lookup(id.clone()));
                }
            }
        }
        Ok(())
    }

    async fn read_page<'a>(&self, mut pages: Pages<'a>) -> (Pages<'a>, Page) {
        let ids = match pages.next().await {
            Ok(Some(ids)) => ids,
            Ok(None) => return (pages, Page::End),
            Err(error) => return (pages, Page::Broken(error, Vec::new())),
        };
        let Some(store) = &self.maintenance else {
            return (pages, Page::Tenants(ids, MaintenanceSnapshot::default()));
        };
        match store.load().await {
            Ok(snapshot) => (pages, Page::Tenants(ids, snapshot)),
            Err(error) => {
                laravel::report(laravel::Error::msg(error.to_string()));
                (pages, Page::Broken(RunError::Maintenance, ids))
            }
        }
    }
}
