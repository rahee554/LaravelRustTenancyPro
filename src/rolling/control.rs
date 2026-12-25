//! What an operator does to a rollout: start, pause, resume, cancel and retry.

use laravel::db::{self, Transaction};

use super::state::{RolloutEvent, TenantEvent, next_rollout};
use super::store::{ACTIVE, add_tenant, lock, move_tenants, now, save_state, settle};
use super::{Canary, RolloutError, RolloutPlan, RolloutState, RolloutWorker, Rollouts};

/// What a change inside a transaction gives: a database error rolls back, a refusal has written
/// nothing that matters.
type Change<T> = laravel::Result<Result<T, RolloutError>>;

/// What [`Rollouts::resume`] did.
#[derive(Debug)]
pub enum Resumed {
    /// The caller has the rollout now and must run the worker.
    Work(RolloutWorker),
    /// The process that was finishing its tenants sees the change and goes on by itself.
    ByItsProcess,
}

fn conclude<T>(done: Change<T>) -> Result<T, RolloutError> {
    match done {
        Ok(result) => result,
        // The only unique values that can clash are the number and the key of an unfinished rollout.
        Err(error) if db::is_unique_violation(&error) => Err(RolloutError::Unfinished),
        Err(error) => Err(RolloutError::store(error)),
    }
}

fn token() -> Result<String, RolloutError> {
    laravel_core::str::try_random(32).map_err(RolloutError::store)
}

impl Rollouts {
    /// Saves a new rollout over every tenant and takes the right to work on it.
    ///
    /// # Errors
    ///
    /// [`RolloutError::Unfinished`] while another rollout is not finished,
    /// [`RolloutError::NoTenants`] and [`RolloutError::BadCanary`] for a plan that cannot work.
    /// Nothing is saved then.
    pub async fn start(&self, plan: &RolloutPlan) -> Result<RolloutWorker, RolloutError> {
        let conn = self.connection()?;
        let (token, lease) = (token()?, self.lease_end());
        let done = conn
            .transaction_with_attempts(3, async |tx| create(tx, plan, &token, lease).await)
            .await;
        Ok(self.worker(conclude(done)?, token))
    }

    /// Starts no further tenant until [`resume`](Self::resume). Pausing twice is fine.
    ///
    /// # Errors
    ///
    /// [`RolloutError::Refused`] when the rollout is cancelled or finished.
    pub async fn pause(&self) -> Result<RolloutState, RolloutError> {
        self.change(RolloutEvent::Pause).await
    }

    /// Ends the rollout. Returns [`RolloutState::Cancelling`] while a tenant that had started is
    /// being finished. Tenants that had their turn stay migrated.
    ///
    /// # Errors
    ///
    /// [`RolloutError::Refused`] when the rollout is finished.
    pub async fn cancel(&self) -> Result<RolloutState, RolloutError> {
        self.change(RolloutEvent::Cancel).await
    }

    /// Goes on with a paused rollout, or with one whose process died.
    ///
    /// # Errors
    ///
    /// [`RolloutError::Busy`] while another process works on it, and [`RolloutError::Refused`]
    /// when it is cancelled or finished.
    pub async fn resume(&self) -> Result<Resumed, RolloutError> {
        self.take_up(RolloutEvent::Resume).await
    }

    /// Runs the tenants that failed or were skipped again, in the same rollout: after a failed
    /// canary the canary first, then the tenants that were never started.
    ///
    /// # Errors
    ///
    /// [`RolloutError::Refused`] unless the rollout completed or stopped at the canary,
    /// [`RolloutError::NothingToRetry`], and [`RolloutError::Unfinished`].
    pub async fn retry(&self) -> Result<Resumed, RolloutError> {
        self.take_up(RolloutEvent::Retry).await
    }

    async fn change(&self, event: RolloutEvent) -> Result<RolloutState, RolloutError> {
        let conn = self.connection()?;
        let id = self.latest(&conn).await?;
        let done = conn
            .transaction_with_attempts(3, async |tx| apply(tx, id, event).await)
            .await;
        conclude(done)
    }

    async fn take_up(&self, event: RolloutEvent) -> Result<Resumed, RolloutError> {
        let conn = self.connection()?;
        let id = self.latest(&conn).await?;
        let (token, lease) = (token()?, self.lease_end());
        let done = conn
            .transaction_with_attempts(3, async |tx| take(tx, id, event, &token, lease).await)
            .await;
        Ok(if conclude(done)? {
            Resumed::Work(self.worker(id, token))
        } else {
            Resumed::ByItsProcess
        })
    }

    fn worker(&self, id: i64, token: String) -> RolloutWorker {
        RolloutWorker {
            rollouts: self.clone(),
            id,
            token,
        }
    }
}

fn refused(event: RolloutEvent, state: RolloutState) -> RolloutError {
    let action = match event {
        RolloutEvent::Pause => "pause",
        RolloutEvent::Cancel => "cancel",
        RolloutEvent::Retry => "retry",
        _ => "resume",
    };
    RolloutError::Refused { action, state }
}

async fn apply(tx: &mut Transaction<'_>, id: i64, event: RolloutEvent) -> Change<RolloutState> {
    let rollout = lock(tx, id).await?;
    let Some(next) = next_rollout(rollout.state, event) else {
        return Ok(Err(refused(event, rollout.state)));
    };
    if next != rollout.state {
        save_state(tx, id, next).await?;
    }
    if rollout.live_for(now()) == 0 {
        move_tenants(tx, id, TenantEvent::Lost).await?;
    }
    settle(tx, &rollout, next).await.map(Ok)
}

/// Gives the rollout to the worker `token`; `false` when its live process goes on by itself.
async fn take(
    tx: &mut Transaction<'_>,
    id: i64,
    event: RolloutEvent,
    token: &str,
    lease: i64,
) -> Change<bool> {
    let rollout = lock(tx, id).await?;
    let Some(next) = next_rollout(rollout.state, event) else {
        return Ok(Err(refused(event, rollout.state)));
    };
    let live = rollout.live_for(now());
    if live > 0 && next == rollout.state {
        return Ok(Err(RolloutError::Busy(live.unsigned_abs())));
    }
    if event == RolloutEvent::Retry && move_tenants(tx, id, TenantEvent::Retry).await? == 0 {
        return Ok(Err(RolloutError::NothingToRetry));
    }
    if next != rollout.state {
        save_state(tx, id, next).await?;
    }
    if live > 0 {
        return Ok(Ok(false));
    }
    move_tenants(tx, id, TenantEvent::Lost).await?;
    db::query!(
        tx,
        "UPDATE tenant_rollouts SET worker = {token}, lease_until = {lease} WHERE id = {id}"
    )
    .update()
    .await?;
    settle(tx, &rollout, next).await?;
    Ok(Ok(true))
}

async fn create(
    tx: &mut Transaction<'_>,
    plan: &RolloutPlan,
    token: &str,
    lease: i64,
) -> Change<i64> {
    let last = tx
        .query("SELECT id FROM tenant_rollouts ORDER BY id DESC LIMIT 1")
        .scalar::<i64>()
        .await?;
    let rows = tx
        .query("SELECT id, status FROM tenants ORDER BY id")
        .select()
        .await?;
    let tenants = rows
        .iter()
        .map(|row| Ok((row.try_get("id")?, row.try_get("status")?)))
        .collect::<laravel::Result<Vec<(String, String)>>>()?;
    let order = match arrange(&tenants, plan) {
        Ok(order) => order,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let id = last.unwrap_or(0) + 1;
    let state = RolloutState::Running.as_str();
    let (size, pause) = (plan.size(), i64::from(plan.batch_pause));
    let now = now();
    db::query!(
        tx,
        "INSERT INTO tenant_rollouts (id, active_key, state, batch_size, batch_pause, revision, \
         worker, lease_until, started_at) \
         VALUES ({id}, {ACTIVE}, {state}, {size}, {pause}, 0, {token}, {lease}, {now})"
    )
    .insert()
    .await?;
    for ((tenant, batch), seq) in order.into_iter().zip(1_i64..) {
        add_tenant(tx, id, tenant, seq, batch, false).await?;
    }
    Ok(Ok(id))
}

/// The order of a rollout: the canary as batch 0, then every other tenant, whatever its status, in
/// batches from 1. `tenants` are ids with their status.
fn arrange<'a>(
    tenants: &'a [(String, String)],
    plan: &RolloutPlan,
) -> Result<Vec<(&'a str, i64)>, RolloutError> {
    let active = tenants
        .iter()
        .filter(|(_, status)| status == "active")
        .map(|(id, _)| id.as_str());
    if active.clone().next().is_none() {
        return Err(RolloutError::NoTenants);
    }
    let mut canary: Vec<&str> = Vec::new();
    match &plan.canary {
        Canary::First(count) => canary.extend(active.take(*count as usize)),
        Canary::Tenants(named) => {
            for wanted in named {
                let found = active
                    .clone()
                    .find(|id| *id == wanted.as_str())
                    .ok_or_else(|| RolloutError::BadCanary(wanted.to_string()))?;
                if !canary.contains(&found) {
                    canary.push(found);
                }
            }
        }
    }
    let size = plan.size();
    let rest = tenants
        .iter()
        .map(|(id, _)| id.as_str())
        .filter(|id| !canary.contains(id))
        .zip(0_i64..)
        .map(|(id, place)| (id, 1 + place / size));
    Ok(canary.iter().map(|id| (*id, 0)).chain(rest).collect())
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
