//! The work of a rollout: batch after batch, each tenant through the application's backend.

use std::panic::AssertUnwindSafe;
use std::pin::pin;
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{Either, join_all, select};
use laravel::db;

use super::claim::{Next, Outcome};
use super::state::TenantEvent;
use super::{RolloutError, RolloutState, RolloutWorker};
use crate::backend::TenancyBackend;
use crate::ops::pending_of;
use crate::plan::Target;
use crate::run_each::{CancelToken, clean};
use crate::tenant::TenantId;

#[cfg(all(test, feature = "sqlite"))]
mod errorlog_tests;

/// How often a wait between two batches looks for a pause, a cancel or an interrupt.
const LOOK: Duration = Duration::from_secs(1);

impl RolloutWorker {
    /// Works until the rollout ends or is paused, and returns the state it then has. Cancelling
    /// `interrupt` (Ctrl+C) finishes the running tenants and pauses the rollout.
    ///
    /// A tenant whose migration fails, or panics, is an outcome in the rollout's status, not an
    /// error here. The migrations share the caller's task: one that blocks the thread blocks the
    /// others.
    ///
    /// # Errors
    ///
    /// [`RolloutError::Store`] when the central database fails, and [`RolloutError::TakenOver`].
    /// Running tenants are finished first. The rollout can be resumed.
    pub async fn run(
        self,
        backend: &dyn TenancyBackend,
        interrupt: &CancelToken,
    ) -> Result<RolloutState, RolloutError> {
        let work = pin!(self.batches(backend, interrupt));
        let alive = pin!(self.report_alive());
        let done = match select(work, alive).await {
            Either::Left((done, _)) => done,
            Either::Right((never, _)) => match never {},
        };
        if done.is_err() {
            self.let_go().await;
        }
        done
    }

    async fn batches(
        &self,
        backend: &dyn TenancyBackend,
        interrupt: &CancelToken,
    ) -> Result<RolloutState, RolloutError> {
        let (size, pause) = self.pace().await?;
        let mut first = true;
        loop {
            let mut next = self.next(interrupt.is_cancelled()).await?;
            if !first && pause > 0 && matches!(next, Next::Batch(_)) {
                self.wait(pause, interrupt).await;
                next = self.next(interrupt.is_cancelled()).await?;
            }
            first = false;
            let batch = match next {
                Next::Batch(batch) => batch,
                Next::End(state) => return Ok(state),
            };
            let lanes = (0..size).map(|_| self.lane(backend, batch, interrupt));
            // Every lane ends by itself: a tenant that has started is never cut off.
            for lane in join_all(lanes).await {
                lane?;
            }
        }
    }

    /// Takes one tenant of the batch after another.
    async fn lane(
        &self,
        backend: &dyn TenancyBackend,
        batch: i64,
        interrupt: &CancelToken,
    ) -> Result<(), RolloutError> {
        while !interrupt.is_cancelled() {
            let Some(tenant) = self.claim(batch).await? else {
                break;
            };
            let end = self.turn(backend, &tenant).await;
            self.finish(&tenant, &end).await?;
        }
        Ok(())
    }

    async fn turn(&self, backend: &dyn TenancyBackend, tenant: &str) -> Outcome {
        if TenantId::new(tenant).is_err() {
            return failed("the tenant id is not valid");
        }
        match self.rollouts.tenant_status(tenant).await {
            Ok(Some(status)) if status == "active" => {}
            Ok(Some(status)) => return ended(TenantEvent::NotActive, Some(clean(&status))),
            Ok(None) => return ended(TenantEvent::Deleted, None),
            Err(error) => {
                let cause = laravel::Error::msg(error.to_string());
                crate::errorlog::for_tenant(tenant, || laravel::report(cause));
                return failed("the tenant could not be looked up");
            }
        }
        let target = Target::Tenant(tenant.to_owned());
        let work = AssertUnwindSafe(migrate(backend, &target)).catch_unwind();
        let message = match work.await {
            Ok(Ok(applied)) => {
                return Outcome {
                    applied: i64::try_from(applied).unwrap_or(i64::MAX),
                    ..ended(TenantEvent::Migrated, None)
                };
            }
            Ok(Err(message)) => message,
            // The panic text is not repeated: it can hold anything.
            Err(_) => "the migration panicked".to_owned(),
        };
        // Deleted while it was being migrated: that is why it failed.
        if matches!(self.rollouts.tenant_status(tenant).await, Ok(None)) {
            return ended(TenantEvent::Deleted, None);
        }
        failed(&message)
    }

    /// Waits between two batches, unless the rollout stops running meanwhile.
    async fn wait(&self, seconds: i64, interrupt: &CancelToken) {
        for _ in 0..seconds {
            if interrupt.is_cancelled() || !self.is_running().await {
                return;
            }
            laravel::task::sleep(LOOK).await;
        }
    }

    /// The batch size and the seconds between two batches, as saved at the start.
    async fn pace(&self) -> Result<(i64, i64), RolloutError> {
        let conn = self.rollouts.connection()?;
        let id = self.id;
        let row = db::query!(
            conn,
            "SELECT batch_size, batch_pause FROM tenant_rollouts WHERE id = {id}"
        )
        .use_write_connection()
        .select_one_as::<(i64, i64)>()
        .await
        .map_err(RolloutError::store)?;
        let (size, pause) = row.ok_or(RolloutError::NoRollout)?;
        Ok((size.max(1), pause))
    }
}

fn ended(event: TenantEvent, message: Option<String>) -> Outcome {
    Outcome {
        event,
        applied: 0,
        message,
    }
}

fn failed(message: &str) -> Outcome {
    ended(TenantEvent::Failed, Some(clean(message)))
}

/// Runs what is pending for one tenant, as `tenant:migrate` does, and returns how many migrations
/// that were. A database error can quote a tenant's data, so it goes to the application's error
/// reporter only; the message kept in the central database names the migration.
async fn migrate(backend: &dyn TenancyBackend, target: &Target) -> Result<usize, String> {
    let report = |error: String| {
        let tenant = match target {
            Target::Tenant(id) => id.as_str(),
            Target::Central => "",
        };
        let cause = laravel::Error::msg(error);
        crate::errorlog::for_tenant(tenant, || laravel::report(cause));
    };
    let before = match pending_of(backend, target).await {
        Ok(status) => status.pending,
        Err(error) => {
            report(error.to_string());
            return Err("the pending migrations could not be read; see the error log".to_owned());
        }
    };
    if before.is_empty() {
        return Ok(0);
    }
    let ran = backend.apply_migrations(target, &before).await;
    let left = pending_of(backend, target)
        .await
        .map(|status| status.pending);
    if let Err(error) = &ran {
        report(error.to_string());
    }
    match (ran, left) {
        (Ok(()), Ok(left)) if left.is_empty() => Ok(before.len()),
        (_, Ok(left)) => Err(match left.first() {
            Some(name) => format!("stopped at migration `{name}`; see the error log"),
            None => "the migrations ran, but the run ended with an error; see the error log".into(),
        }),
        (_, Err(error)) => {
            report(error.to_string());
            Err("the migrations left to run could not be read; see the error log".to_owned())
        }
    }
}
