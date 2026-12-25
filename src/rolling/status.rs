//! What the latest rollout did so far, read from the central tables.

use laravel::db::{self, Connection, Row};

use super::store::{now, rollout_state, tenant_state};
use super::{RolloutError, RolloutState, Rollouts, TenantState};
use crate::run_each::clean;

/// One rollout and every tenant in it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RolloutStatus {
    /// The rollout's number.
    pub id: i64,
    /// Where it is.
    pub state: RolloutState,
    /// Whether a process has reported that it works on it, within the lease.
    pub worked_on: bool,
    /// How many tenants a batch has.
    pub batch_size: i64,
    /// Seconds between two batches.
    pub batch_pause: i64,
    /// When it was started, in seconds since 1970.
    pub started_at: i64,
    /// When it ended.
    pub finished_at: Option<i64>,
    /// Its tenants in their order.
    pub tenants: Vec<RolloutTenant>,
}

/// One tenant of a rollout.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RolloutTenant {
    /// The tenant's id.
    pub tenant: String,
    /// Its batch; 0 is the canary.
    pub batch: i64,
    /// Where it is.
    pub state: TenantState,
    /// How often its turn began.
    pub attempts: i64,
    /// How many migrations the rollout ran for it.
    pub applied: i64,
    /// Whether it was created after the rollout began.
    pub late: bool,
    /// Why it failed, or the status it was skipped for.
    pub message: Option<String>,
}

impl Rollouts {
    /// The latest rollout, or `None` when there never was one. Read only.
    ///
    /// # Errors
    ///
    /// [`RolloutError::Store`] when the central tables cannot be read.
    pub async fn status(&self) -> Result<Option<RolloutStatus>, RolloutError> {
        let conn = self.connection()?;
        let id = match self.latest(&conn).await {
            Ok(id) => id,
            Err(RolloutError::NoRollout) => return Ok(None),
            Err(error) => return Err(error),
        };
        read(&conn, id).await.map(Some).map_err(RolloutError::store)
    }
}

async fn read(conn: &Connection, id: i64) -> laravel::Result<RolloutStatus> {
    let row = db::query!(
        conn,
        "SELECT state, worker, lease_until, batch_size, batch_pause, started_at, finished_at \
         FROM tenant_rollouts WHERE id = {id}"
    )
    .use_write_connection()
    .select_one()
    .await?
    .ok_or_else(|| laravel::Error::msg("the rollout's row is gone"))?;
    let tenants = db::query!(
        conn,
        "SELECT tenant_id, batch, state, attempts, applied, late, message \
         FROM tenant_rollout_tenants WHERE rollout_id = {id} ORDER BY seq"
    )
    .use_write_connection()
    .select()
    .await?;
    let has_worker = row.try_get::<Option<String>>("worker")?.is_some();
    Ok(RolloutStatus {
        id,
        state: rollout_state(&row)?,
        worked_on: has_worker && row.try_get::<i64>("lease_until")? > now(),
        batch_size: row.try_get("batch_size")?,
        batch_pause: row.try_get("batch_pause")?,
        started_at: row.try_get("started_at")?,
        finished_at: row.try_get("finished_at")?,
        tenants: tenants
            .iter()
            .map(tenant)
            .collect::<laravel::Result<Vec<_>>>()?,
    })
}

fn tenant(row: &Row) -> laravel::Result<RolloutTenant> {
    Ok(RolloutTenant {
        tenant: row.try_get("tenant_id")?,
        batch: row.try_get("batch")?,
        state: tenant_state(row)?,
        attempts: row.try_get("attempts")?,
        applied: row.try_get("applied")?,
        late: row.try_get::<i64>("late")? != 0,
        message: row.try_get("message")?,
    })
}

impl RolloutStatus {
    /// How many tenants are in `state`.
    pub fn count(&self, state: TenantState) -> usize {
        self.tenants.iter().filter(|t| t.state == state).count()
    }

    /// Whether every tenant that is still there and active was migrated.
    pub fn succeeded(&self) -> bool {
        self.state == RolloutState::Completed && self.count(TenantState::Failed) == 0
    }

    /// Output lines for the console: the totals, each tenant that needs a look, and what to do.
    pub fn lines(&self) -> Vec<String> {
        let of = |state| self.count(state);
        let canary = self.tenants.iter().filter(|t| t.batch == 0).count();
        let mut out = vec![
            format!("Rollout {}: {}", self.id, self.state),
            format!(
                "{} tenants: {} done, {} failed, {} skipped, {} gone, {} running, {} waiting",
                self.tenants.len(),
                of(TenantState::Done),
                of(TenantState::Failed),
                of(TenantState::Skipped),
                of(TenantState::Gone),
                of(TenantState::Running),
                of(TenantState::Pending),
            ),
            format!(
                "Canary: {canary}. Batches of {}, {} seconds between batches.",
                self.batch_size, self.batch_pause
            ),
        ];
        out.extend(self.tenants.iter().filter_map(RolloutTenant::line));
        out.extend(self.advice().map(str::to_owned));
        out
    }

    fn advice(&self) -> Option<&'static str> {
        let again = self.count(TenantState::Failed) + self.count(TenantState::Skipped) > 0;
        match self.state {
            RolloutState::Running if !self.worked_on => {
                Some("No process works on it: go on with `tenant:rollout resume`.")
            }
            RolloutState::Paused => Some("Go on with `tenant:rollout resume`."),
            RolloutState::Cancelling if !self.worked_on => {
                Some("Its process is gone: end it with `tenant:rollout cancel`.")
            }
            RolloutState::CanaryFailed if again => {
                Some("No other tenant was started. Fix the cause, then `tenant:rollout retry`.")
            }
            RolloutState::CanaryFailed => {
                Some("No other tenant was started. Start a new rollout with another canary.")
            }
            RolloutState::Completed if again => {
                Some("Run the failed and skipped tenants again with `tenant:rollout retry`.")
            }
            _ => None,
        }
    }
}

impl RolloutTenant {
    /// The tenant's line, or `None` when there is nothing to say: it waits, or went as planned.
    fn line(&self) -> Option<String> {
        let what = match self.state {
            TenantState::Done if self.late => "done",
            TenantState::Pending if self.attempts > 0 => "interrupted or waiting for another try",
            TenantState::Pending | TenantState::Done => return None,
            other => other.as_str(),
        };
        let role = match (self.batch, self.late) {
            (0, _) => " (canary)",
            (_, true) => " (created during the rollout)",
            _ => "",
        };
        let why = self.message.as_deref().unwrap_or_default();
        let colon = if why.is_empty() { "" } else { ": " };
        Some(clean(&format!(
            "  {}{role}: {what}{colon}{why}",
            self.tenant
        )))
    }
}
