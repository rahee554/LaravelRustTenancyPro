//! Console command `tenant:rollout`, over [`crate::rolling`].
//!
//! ```text
//! tenant:rollout start [--canary=N | --canary-tenant=<id>...] [--batch=N] [--batch-pause=SECONDS]
//! tenant:rollout status | pause | resume | cancel | retry
//! ```
//!
//! `start`, `resume` and `retry` do the work in this process and end when the rollout does. The
//! others only change or read the central tables, so they work from any process, and need no
//! backend. The working process needs the application's registered [`TenancyBackend`], as
//! `tenant:migrate` does; without one nothing is saved.
//!
//! Exit status 0 when every tenant that is still active was migrated, 1 when one failed or the
//! rollout stopped before its end, 130 after Ctrl+C (and `SIGTERM` on Unix), which finishes the
//! running tenants and pauses the rollout.

use laravel::console::{Console, Signal, clap};
use laravel::container::Registrar;

use crate::backend::TenancyBackend;
use crate::rolling::{
    Canary, MAX_BATCH_SIZE, Resumed, RolloutError, RolloutPlan, RolloutState, RolloutWorker,
    Rollouts,
};
use crate::run_each::CancelToken;
use crate::tenant::TenantId;

/// Migrate every tenant step by step: a canary first, then batches.
#[derive(clap::Parser)]
#[command(name = "tenant:rollout")]
struct TenantRollout {
    /// `start`, `status`, `pause`, `resume`, `cancel` or `retry`.
    #[arg(value_enum)]
    action: Action,
    /// For `start`: how many tenants go first (default 1; 0 for none).
    #[arg(long, conflicts_with = "canary_tenants")]
    canary: Option<u32>,
    /// For `start`: a tenant that goes first. Repeat for several.
    #[arg(long = "canary-tenant")]
    canary_tenants: Vec<String>,
    /// For `start`: how many tenants are migrated at the same time (default 10).
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_BATCH_SIZE)))]
    batch: Option<u32>,
    /// For `start`: seconds to wait after each batch (default 0).
    #[arg(long)]
    batch_pause: Option<u32>,
    /// The central database connection. Defaults to the application's default connection.
    #[arg(long)]
    connection: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Action {
    Start,
    Status,
    Pause,
    Resume,
    Cancel,
    Retry,
}

fn failure(error: RolloutError) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}

impl TenantRollout {
    fn plan(&self) -> laravel::Result<RolloutPlan> {
        let default = RolloutPlan::default();
        let named = self
            .canary_tenants
            .iter()
            .map(|id| TenantId::new(id.as_str()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        Ok(RolloutPlan {
            canary: match self.canary {
                Some(count) => Canary::First(count),
                None if named.is_empty() => default.canary,
                None => Canary::Tenants(named),
            },
            batch_size: self.batch.unwrap_or(default.batch_size),
            batch_pause: self.batch_pause.unwrap_or(default.batch_pause),
        })
    }

    fn has_plan(&self) -> bool {
        self.canary.is_some()
            || !self.canary_tenants.is_empty()
            || self.batch.is_some()
            || self.batch_pause.is_some()
    }
}

#[laravel::console::command]
impl TenantRollout {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        if self.action != Action::Start && self.has_plan() {
            return Err(laravel::Error::msg(
                "refusing: --canary, --canary-tenant, --batch and --batch-pause belong to `start`; \
                 a rollout keeps the plan it was started with",
            ));
        }
        let central = self
            .connection
            .clone()
            .unwrap_or_else(|| laravel::config().database.default.clone());
        let rollouts = Rollouts::new(central);
        match self.action {
            Action::Status => match rollouts.status().await.map_err(failure)? {
                Some(status) => status.lines().iter().for_each(|line| console.line(line)),
                None => console.line("There is no rollout yet."),
            },
            Action::Pause => {
                let state = rollouts.pause().await.map_err(failure)?;
                console.line(format!(
                    "The rollout is {state}. A tenant that has started is still finished."
                ));
            }
            Action::Cancel => {
                let state = rollouts.cancel().await.map_err(failure)?;
                console.line(if state == RolloutState::Cancelling {
                    "Cancelling: the tenants that have started are still finished.".to_owned()
                } else {
                    format!("The rollout is {state}.")
                });
            }
            Action::Start | Action::Resume | Action::Retry => {
                return self.work(&rollouts, console).await;
            }
        }
        Ok(0)
    }
}

impl TenantRollout {
    async fn work(&self, rollouts: &Rollouts, console: &mut Console) -> laravel::Result<u8> {
        // First, so that a missing backend leaves the rollout as it was.
        let backend = laravel::resolve::<dyn TenancyBackend>().await?;
        let interrupt = CancelToken::default();
        let interrupted = interrupt.clone();
        #[cfg(unix)]
        let signals = [Signal::Interrupt, Signal::Terminate];
        #[cfg(not(unix))]
        let signals = [Signal::Interrupt];
        console
            .trap(signals, move |_| interrupted.cancel())
            .map_err(|error| laravel::Error::msg(error.to_string()))?;

        let taken = match self.action {
            Action::Start => rollouts.start(&self.plan()?).await.map(Resumed::Work),
            Action::Retry => rollouts.retry().await,
            _ => rollouts.resume().await,
        };
        let worker: RolloutWorker = match taken.map_err(failure)? {
            Resumed::Work(worker) => worker,
            Resumed::ByItsProcess => {
                console.line(
                    "Resumed. The process that was finishing its tenants goes on. If it was \
                     killed, resume again in a minute.",
                );
                return Ok(0);
            }
        };
        let id = worker.rollout();
        console.line(format!(
            "Rollout {id} is running. Follow it from another terminal with `tenant:rollout status`."
        ));
        let ended = worker.run(&*backend, &interrupt).await;
        let status = rollouts.status().await.map_err(failure)?;
        for line in status.iter().flat_map(|status| status.lines()) {
            console.line(line);
        }
        let state = ended.map_err(failure)?;
        if interrupt.is_cancelled() && state == RolloutState::Paused {
            console.line("Interrupted: the rollout is paused.");
            return Ok(130);
        }
        Ok(u8::from(!status.is_some_and(|status| status.succeeded())))
    }
}

/// Registers `tenant:rollout`.
pub fn register(app: &mut Registrar) {
    app.commands().add::<TenantRollout>();
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
