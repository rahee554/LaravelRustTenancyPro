//! The two central tables, and the steps every change of them shares.
//!
//! Every change is one transaction that first writes the rollout's row ([`lock`]). That write is the
//! lock: a second process waits for it on MySQL, MariaDB, PostgreSQL and SQLite alike, so no
//! dialect's `FOR UPDATE` is needed, and what is read afterwards is current. Statements go through
//! `db::query!`, which writes each driver's own placeholders. Writes inside a transaction are never
//! replayed by the framework, so a change happens once or not at all.
//!
//! `active_key` is unique and only set while a rollout is not finished: the database itself refuses
//! a second one.

use laravel::db::{self, Row, Transaction};

use super::state::{Counts, Tally, judge, next_rollout, next_tenant};
use super::state::{RolloutEvent, TenantEvent};
use super::{RolloutState, TenantState};
use crate::maintenance::now_unix_seconds;

/// The central table with one row per rollout.
pub const ROLLOUTS_TABLE: &str = "tenant_rollouts";
/// The central table with one row per tenant of a rollout.
pub const ROLLOUT_TENANTS_TABLE: &str = "tenant_rollout_tenants";

/// `tenant_rollouts.active_key` of the one rollout that is not finished.
pub(super) const ACTIVE: &str = "active";

pub(super) fn now() -> i64 {
    i64::try_from(now_unix_seconds()).unwrap_or(i64::MAX)
}

fn invalid_row() -> laravel::Error {
    laravel::Error::msg("the rollout tables have an invalid row")
}

pub(super) fn rollout_state(row: &Row) -> laravel::Result<RolloutState> {
    RolloutState::parse(&row.try_get::<String>("state")?).ok_or_else(invalid_row)
}

pub(super) fn tenant_state(row: &Row) -> laravel::Result<TenantState> {
    TenantState::parse(&row.try_get::<String>("state")?).ok_or_else(invalid_row)
}

/// A rollout's row, held until the transaction ends.
pub(super) struct Locked {
    pub(super) id: i64,
    pub(super) state: RolloutState,
    pub(super) batch_size: i64,
    pub(super) worker: Option<String>,
    pub(super) lease_until: i64,
}

impl Locked {
    /// Seconds for which another process may still be working on the rollout, 0 when none is.
    pub(super) fn live_for(&self, now: i64) -> i64 {
        match self.worker {
            Some(_) => self.lease_until.saturating_sub(now).max(0),
            None => 0,
        }
    }

    pub(super) fn is_worked_by(&self, token: &str) -> bool {
        self.worker.as_deref() == Some(token)
    }
}

/// Locks the rollout's row, then reads it. It must be the first statement of its transaction:
/// MySQL's snapshot is then taken after the lock.
pub(super) async fn lock(tx: &mut Transaction<'_>, id: i64) -> laravel::Result<Locked> {
    db::query!(
        tx,
        "UPDATE tenant_rollouts SET revision = revision + 1 WHERE id = {id}"
    )
    .update()
    .await?;
    let row = db::query!(
        tx,
        "SELECT state, batch_size, worker, lease_until FROM tenant_rollouts WHERE id = {id}"
    )
    .select_one()
    .await?
    .ok_or_else(|| laravel::Error::msg("the rollout's row is gone"))?;
    Ok(Locked {
        id,
        state: rollout_state(&row)?,
        batch_size: row.try_get("batch_size")?,
        worker: row.try_get("worker")?,
        lease_until: row.try_get("lease_until")?,
    })
}

/// Saves the rollout's state. A finished one gives up its active key and its worker; one that is
/// started again takes the key back, which the database refuses while another rollout has it.
pub(super) async fn save_state(
    tx: &mut Transaction<'_>,
    id: i64,
    state: RolloutState,
) -> laravel::Result<()> {
    let text = state.as_str();
    if state.is_finished() {
        let now = now();
        db::query!(
            tx,
            "UPDATE tenant_rollouts SET state = {text}, active_key = NULL, worker = NULL, \
             lease_until = 0, finished_at = {now} WHERE id = {id}"
        )
        .update()
        .await?;
    } else {
        db::query!(
            tx,
            "UPDATE tenant_rollouts SET state = {text}, active_key = {ACTIVE}, \
             finished_at = NULL WHERE id = {id}"
        )
        .update()
        .await?;
    }
    Ok(())
}

/// Moves every tenant of the rollout for which `event` is allowed. Returns how many moved.
pub(super) async fn move_tenants(
    tx: &mut Transaction<'_>,
    id: i64,
    event: TenantEvent,
) -> laravel::Result<u64> {
    let mut moved = 0;
    for from in TenantState::ALL {
        let Some(to) = next_tenant(from, event) else {
            continue;
        };
        let (from, to) = (from.as_str(), to.as_str());
        moved += db::query!(
            tx,
            "UPDATE tenant_rollout_tenants SET state = {to}, message = NULL, finished_at = NULL \
             WHERE rollout_id = {id} AND state = {from}"
        )
        .update()
        .await?;
    }
    Ok(moved)
}

pub(super) async fn tally(tx: &mut Transaction<'_>, id: i64) -> laravel::Result<Tally> {
    let canary = db::query!(
        tx,
        "SELECT state, COUNT(*) AS total FROM tenant_rollout_tenants \
         WHERE rollout_id = {id} AND batch = 0 GROUP BY state"
    )
    .select()
    .await?;
    let rest = db::query!(
        tx,
        "SELECT state, COUNT(*) AS total FROM tenant_rollout_tenants \
         WHERE rollout_id = {id} AND batch > 0 GROUP BY state"
    )
    .select()
    .await?;
    Ok(Tally {
        canary: counts(&canary)?,
        rest: counts(&rest)?,
    })
}

fn counts(rows: &[Row]) -> laravel::Result<Counts> {
    let mut counts = Counts::default();
    for row in rows {
        let total = u64::try_from(row.try_get::<i64>("total")?).map_err(|_| invalid_row())?;
        counts.add(tenant_state(row)?, total);
    }
    Ok(counts)
}

/// Adds a tenant that waits for its turn.
pub(super) async fn add_tenant(
    tx: &mut Transaction<'_>,
    id: i64,
    tenant: &str,
    seq: i64,
    batch: i64,
    late: bool,
) -> laravel::Result<()> {
    let (state, late) = (TenantState::Pending.as_str(), i64::from(late));
    db::query!(
        tx,
        "INSERT INTO tenant_rollout_tenants \
         (rollout_id, tenant_id, seq, batch, state, attempts, applied, late) \
         VALUES ({id}, {tenant}, {seq}, {batch}, {state}, 0, 0, {late})"
    )
    .insert()
    .await?;
    Ok(())
}

/// Adds the tenants created since the rollout began, in batches after the last one. The process
/// that created them may still run the old code. Returns whether there were any.
async fn add_late_tenants(tx: &mut Transaction<'_>, rollout: &Locked) -> laravel::Result<bool> {
    let id = rollout.id;
    let new = db::query!(
        tx,
        "SELECT id FROM tenants WHERE NOT EXISTS (SELECT 1 FROM tenant_rollout_tenants r \
         WHERE r.rollout_id = {id} AND r.tenant_id = tenants.id) ORDER BY id"
    )
    .select()
    .await?;
    if new.is_empty() {
        return Ok(false);
    }
    let last = db::query!(
        tx,
        "SELECT batch, seq FROM tenant_rollout_tenants WHERE rollout_id = {id} \
         ORDER BY seq DESC LIMIT 1"
    )
    .select_one()
    .await?
    .ok_or_else(invalid_row)?;
    let (batch, seq): (i64, i64) = (last.try_get("batch")?, last.try_get("seq")?);
    for (row, place) in new.iter().zip(0_i64..) {
        let tenant: String = row.try_get("id")?;
        let batch = batch + 1 + place / rollout.batch_size.max(1);
        add_tenant(tx, id, &tenant, seq + 1 + place, batch, true).await?;
    }
    Ok(true)
}

/// Ends the rollout, or its cancelling, when the counts say so. Returns the state it has now.
pub(super) async fn settle(
    tx: &mut Transaction<'_>,
    rollout: &Locked,
    state: RolloutState,
) -> laravel::Result<RolloutState> {
    let mut event = judge(&tally(tx, rollout.id).await?);
    if event == Some(RolloutEvent::AllDone)
        && state != RolloutState::Cancelling
        && add_late_tenants(tx, rollout).await?
    {
        event = Some(RolloutEvent::Idle);
    }
    let next = event
        .and_then(|event| next_rollout(state, event))
        .unwrap_or(state);
    if next != state {
        save_state(tx, rollout.id, next).await?;
    }
    Ok(next)
}
