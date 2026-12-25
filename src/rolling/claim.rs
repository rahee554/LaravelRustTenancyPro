//! What a worker writes: which tenant it takes, how that ended, that it is alive, and that it left.
//!
//! Each step checks that the rollout still belongs to the worker, in the transaction that holds
//! the rollout's row. A worker that was taken over can therefore start no tenant and save no
//! outcome.

use std::time::Duration;

use laravel::db::{self, Connection, Transaction};

use super::state::{TenantEvent, may_start, next_tenant};
use super::store::{Locked, lock, now, save_state, settle, tally};
use super::{RolloutError, RolloutState, RolloutWorker, Rollouts, TenantState};

/// How one tenant's turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Outcome {
    pub(super) event: TenantEvent,
    /// How many migrations ran.
    pub(super) applied: i64,
    /// Why it was not migrated. Safe to show: no database message.
    pub(super) message: Option<String>,
}

/// What a worker does next, after its running tenants have ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Next {
    /// Work on this batch.
    Batch(i64),
    /// Nothing more: the rollout has this state, and the worker has let go of it.
    End(RolloutState),
}

impl Rollouts {
    /// The number of the latest rollout.
    pub(super) async fn latest(&self, conn: &Connection) -> Result<i64, RolloutError> {
        conn.query("SELECT id FROM tenant_rollouts ORDER BY id DESC LIMIT 1")
            .use_write_connection()
            .scalar::<i64>()
            .await
            .map_err(RolloutError::store)?
            .ok_or(RolloutError::NoRollout)
    }

    /// The tenant's status text now, or `None` when it is deleted.
    pub(super) async fn tenant_status(&self, tenant: &str) -> Result<Option<String>, RolloutError> {
        let conn = self.connection()?;
        db::query!(conn, "SELECT status FROM tenants WHERE id = {tenant}")
            .use_write_connection()
            .scalar::<String>()
            .await
            .map_err(RolloutError::store)
    }
}

/// A statement's answer inside a transaction; `None` when the worker no longer has the rollout.
fn held<T>(done: laravel::Result<Option<T>>) -> Result<T, RolloutError> {
    done.map_err(RolloutError::store)?
        .ok_or(RolloutError::TakenOver)
}

impl RolloutWorker {
    /// Takes the next tenant of `batch`, or `None` when no more may start.
    pub(super) async fn claim(&self, batch: i64) -> Result<Option<String>, RolloutError> {
        let conn = self.rollouts.connection()?;
        let (id, token) = (self.id, self.token.as_str());
        let done = conn
            .transaction_with_attempts(3, async |tx| claim(tx, id, token, batch).await)
            .await;
        held(done)
    }

    /// Saves how `tenant` ended.
    pub(super) async fn finish(&self, tenant: &str, end: &Outcome) -> Result<(), RolloutError> {
        let conn = self.rollouts.connection()?;
        let (id, token) = (self.id, self.token.as_str());
        let done = conn
            .transaction_with_attempts(3, async |tx| finish(tx, id, token, tenant, end).await)
            .await;
        held(done)
    }

    /// Decides what comes next. No tenant of this worker may be running. With `interrupted` a
    /// rollout that is not over is paused.
    pub(super) async fn next(&self, interrupted: bool) -> Result<Next, RolloutError> {
        let conn = self.rollouts.connection()?;
        let (id, token) = (self.id, self.token.as_str());
        let done = conn
            .transaction_with_attempts(3, async |tx| next(tx, id, token, interrupted).await)
            .await;
        held(done)
    }

    /// Reports that this worker is alive, for ever. A report that fails is tried again: when none
    /// gets through, another process may take over.
    pub(super) async fn report_alive(&self) -> std::convert::Infallible {
        let pause = Duration::from_millis(u64::from(self.rollouts.lease) * 250);
        loop {
            laravel::task::sleep(pause).await;
            let Ok(conn) = self.rollouts.connection() else {
                continue;
            };
            let (id, token, until) = (self.id, &self.token, self.rollouts.lease_end());
            let _ = db::query!(
                conn,
                "UPDATE tenant_rollouts SET lease_until = {until} \
                 WHERE id = {id} AND worker = {token}"
            )
            .update()
            .await;
        }
    }

    /// Lets go of the rollout after an error, so that `resume` need not wait for the lease.
    pub(super) async fn let_go(&self) {
        let Ok(conn) = self.rollouts.connection() else {
            return;
        };
        let (id, token) = (self.id, &self.token);
        let _ = db::query!(
            conn,
            "UPDATE tenant_rollouts SET worker = NULL, lease_until = 0 \
             WHERE id = {id} AND worker = {token}"
        )
        .update()
        .await;
    }

    /// Whether the rollout is still running. An error counts as no: the next step reports it.
    pub(super) async fn is_running(&self) -> bool {
        let Ok(conn) = self.rollouts.connection() else {
            return false;
        };
        let id = self.id;
        let state = db::query!(conn, "SELECT state FROM tenant_rollouts WHERE id = {id}")
            .use_write_connection()
            .scalar::<String>()
            .await;
        matches!(state, Ok(Some(text)) if text == RolloutState::Running.as_str())
    }
}

/// The outer `None`: taken over. The inner one: no tenant may start.
async fn claim(
    tx: &mut Transaction<'_>,
    id: i64,
    token: &str,
    batch: i64,
) -> laravel::Result<Option<Option<String>>> {
    let rollout = lock(tx, id).await?;
    if !rollout.is_worked_by(token) {
        return Ok(stands_down(&rollout).map(|_| None));
    }
    if rollout.state != RolloutState::Running || !may_start(batch, &tally(tx, id).await?) {
        return Ok(Some(None));
    }
    let Some(to) = next_tenant(TenantState::Pending, TenantEvent::Claim) else {
        return Ok(Some(None));
    };
    let (from, to, now) = (TenantState::Pending.as_str(), to.as_str(), now());
    let tenant = db::query!(
        tx,
        "SELECT tenant_id FROM tenant_rollout_tenants \
         WHERE rollout_id = {id} AND batch = {batch} AND state = {from} ORDER BY seq LIMIT 1"
    )
    .scalar::<String>()
    .await?;
    let Some(tenant) = tenant else {
        return Ok(Some(None));
    };
    db::query!(
        tx,
        "UPDATE tenant_rollout_tenants SET state = {to}, attempts = attempts + 1, \
         message = NULL, started_at = {now}, finished_at = NULL \
         WHERE rollout_id = {id} AND tenant_id = {tenant}"
    )
    .update()
    .await?;
    Ok(Some(Some(tenant)))
}

/// The state of a rollout that ended, which has no worker; `None` when another process has it.
fn stands_down(rollout: &Locked) -> Option<RolloutState> {
    rollout.state.is_finished().then_some(rollout.state)
}

async fn finish(
    tx: &mut Transaction<'_>,
    id: i64,
    token: &str,
    tenant: &str,
    end: &Outcome,
) -> laravel::Result<Option<()>> {
    let rollout = lock(tx, id).await?;
    let Some(to) = next_tenant(TenantState::Running, end.event) else {
        return Err(laravel::Error::msg("a tenant's turn cannot end like that"));
    };
    if !rollout.is_worked_by(token) {
        return Ok(None);
    }
    let (from, to, now) = (TenantState::Running.as_str(), to.as_str(), now());
    let (applied, message) = (end.applied, end.message.as_deref());
    let saved = db::query!(
        tx,
        "UPDATE tenant_rollout_tenants SET state = {to}, applied = applied + {applied}, \
         message = {message}, finished_at = {now} \
         WHERE rollout_id = {id} AND tenant_id = {tenant} AND state = {from}"
    )
    .update()
    .await?;
    if saved == 0 {
        return Ok(None);
    }
    settle(tx, &rollout, rollout.state).await?;
    Ok(Some(()))
}

async fn next(
    tx: &mut Transaction<'_>,
    id: i64,
    token: &str,
    interrupted: bool,
) -> laravel::Result<Option<Next>> {
    let rollout = lock(tx, id).await?;
    if !rollout.is_worked_by(token) {
        return Ok(stands_down(&rollout).map(Next::End));
    }
    let mut state = settle(tx, &rollout, rollout.state).await?;
    if state == RolloutState::Running && !interrupted {
        let pending = TenantState::Pending.as_str();
        let batch = db::query!(
            tx,
            "SELECT batch FROM tenant_rollout_tenants \
             WHERE rollout_id = {id} AND state = {pending} ORDER BY batch LIMIT 1"
        )
        .scalar::<i64>()
        .await?
        .ok_or_else(|| laravel::Error::msg("a running rollout has no tenant left"))?;
        return Ok(Some(Next::Batch(batch)));
    }
    if state == RolloutState::Running {
        state = RolloutState::Paused;
        save_state(tx, id, state).await?;
    }
    db::query!(
        tx,
        "UPDATE tenant_rollouts SET worker = NULL, lease_until = 0 WHERE id = {id}"
    )
    .update()
    .await?;
    Ok(Some(Next::End(state)))
}
