//! What a run of a move holds, and what it does beside its steps: signs of life, the wait for
//! running requests, progress.

use std::sync::Mutex;
use std::time::Duration;

use futures_util::future::{Either, select};
use laravel::db::Migrations;
use laravel::time::ExactDuration;
use tokio::sync::Mutex as AsyncMutex;

use super::error::{MoveError, MoveResult};
use super::files::Copying;
use super::journal::Move;
use super::place::Place;
use super::server::{NewDatabase, Places};
use super::state::MoveState;
use super::{MoveOptions, MoveProgress, journal_steps};
use crate::maintenance::{MaintenanceScope, MaintenanceState};
use crate::ops::backup::StopFlag;
use crate::optional::optional;
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, TenantId};
use crate::tenant_folder::TenantFolders;
use crate::transfer::run::{Choices, Found, TransferProgress, Watch};
use crate::transfer::session::Session;
use crate::transfer::{Route, TransferError};

/// How often a run reports that it is alive.
const BEAT: Duration = Duration::from_secs(15);

/// What visitors read while their data moves.
const MESSAGE: &str = "We are moving this site to a new database. It will be back soon.";

/// What a new move is to do.
#[derive(Debug, Clone)]
pub(super) enum Ask {
    /// Only an existing move is worked on.
    Existing,
    Convert {
        to: ConnectionEngine,
    },
    Copy {
        from: TenantId,
        domain: String,
        /// `None`: the engine of the original.
        to: Option<ConnectionEngine>,
    },
}

/// What [`World::check`] found out.
#[derive(Debug, Clone)]
pub(super) struct Plan {
    pub(super) old: Place,
    pub(super) new: Place,
    pub(super) proof: i32,
    pub(super) route: Route,
    pub(super) tables: Vec<(String, u64)>,
    pub(super) notes: Vec<String>,
}

/// Everything the checks found out.
pub(super) struct Looked {
    pub(super) plan: Plan,
    pub(super) found: Found,
    /// The migrations that make the new database's tables.
    pub(super) set: Migrations,
    pub(super) choices: Choices,
    /// The stored files to copy.
    pub(super) files: Option<Copying>,
}

pub(super) type Tell<'a> = &'a (dyn Fn(MoveProgress) + Send + Sync);

pub(super) struct Work<'a> {
    pub(super) central: String,
    pub(super) tenant: TenantId,
    pub(super) places: Places,
    pub(super) ask: Ask,
    pub(super) options: &'a MoveOptions,
    pub(super) run: String,
    pub(super) stop: StopFlag,
    pub(super) tell: Tell<'a>,
    pub(super) plan: Mutex<Option<Looked>>,
    /// The locked source, from the copy to the switch.
    pub(super) held: AsyncMutex<Option<Session>>,
}

impl Work<'_> {
    pub(super) fn say(&self, step: &'static str) {
        (self.tell)(MoveProgress::Step(step));
    }

    pub(super) fn stopped(&self) -> MoveResult {
        if self.stop.is_stopped() {
            Err(TransferError::Stopped.into())
        } else {
            Ok(())
        }
    }

    pub(super) fn tenant_of(text: &str) -> MoveResult<TenantId> {
        TenantId::new(text).map_err(|_| MoveError::failed("the journal names no valid tenant"))
    }

    /// Reports that this run is alive and learns whether it still owns the move.
    pub(super) async fn beat(&self, m: &Move) -> MoveResult {
        match journal_steps::beat(&self.central, m).await? {
            None => Err(MoveError::refused("another run has taken this move over")),
            Some(stop) => {
                // A move that has switched is finished, not stopped.
                if stop && m.state < MoveState::Switched {
                    self.stop.stop();
                }
                Ok(())
            }
        }
    }

    /// Runs `work` and reports at the same time. When the move is taken over, the work is asked to
    /// stop and its result is not used.
    pub(super) async fn alive<T>(
        &self,
        m: &Move,
        work: impl Future<Output = MoveResult<T>>,
    ) -> MoveResult<T> {
        self.beat(m).await?;
        let reports = async {
            let mut missed = 0;
            loop {
                laravel::task::sleep(ExactDuration::from(BEAT)).await;
                match self.beat(m).await {
                    Ok(()) => missed = 0,
                    Err(MoveError::Failed(_)) if missed < 4 => missed += 1,
                    Err(lost) => return lost,
                }
            }
        };
        let (work, reports) = (std::pin::pin!(work), std::pin::pin!(reports));
        match select(work, reports).await {
            Either::Left((done, _)) => done,
            Either::Right((lost, work)) => {
                self.stop.stop();
                let _ = work.await;
                Err(lost)
            }
        }
    }

    pub(super) fn new_database(m: &Move) -> MoveResult<NewDatabase> {
        Ok(NewDatabase {
            tenant: Self::tenant_of(&m.tenant)?,
            name: m.new.name()?,
            proof: m.proof,
        })
    }

    /// The folders of the files that go with a copy; `None` when no `TenantFolders` is registered.
    pub(super) async fn files_of(
        &self,
        from: &TenantId,
        new: &TenantId,
        database: &DatabaseName,
    ) -> MoveResult<Option<Copying>> {
        let folders = optional::<TenantFolders>()
            .await
            .map_err(|e| MoveError::failed(e.to_string()))?;
        Ok(folders.map(|folders| Copying::of(&folders, from, new, database)))
    }

    /// [`files_of`](Self::files_of) for a copy that is on its way; `None` for a conversion.
    pub(super) async fn copied_files(&self, m: &Move) -> MoveResult<Option<Copying>> {
        if !m.is_copy() {
            return Ok(None);
        }
        let from = Self::tenant_of(m.source_tenant())?;
        let new = Self::tenant_of(&m.tenant)?;
        self.files_of(&from, &new, &m.new.name()?).await
    }

    pub(super) fn watch<'w>(
        &'w self,
        tell: &'w (dyn Fn(TransferProgress) + Send + Sync),
    ) -> Watch<'w> {
        Watch {
            stop: &self.stop,
            tell,
        }
    }

    pub(super) fn own_entry(m: &Move) -> MoveResult<(MaintenanceScope, MaintenanceState)> {
        let unusable = |_| MoveError::failed("the maintenance entry cannot be written");
        let started = u64::try_from(m.started_at).unwrap_or(0);
        let state = MaintenanceState::new(Some(MESSAGE.to_owned()), Some(120), started)
            .map_err(unusable)?;
        Ok((MaintenanceScope::Tenant(Self::tenant_of(&m.tenant)?), state))
    }

    pub(super) async fn drain(&self, m: &Move) -> MoveResult {
        self.say("waiting for running requests and jobs to end");
        let mut left = self.options.drain;
        while !left.is_zero() {
            self.stopped()?;
            let now = left.min(Duration::from_secs(1));
            laravel::task::sleep(ExactDuration::from(now)).await;
            left -= now;
            if left.as_secs().is_multiple_of(BEAT.as_secs()) {
                self.beat(m).await?;
            }
        }
        self.stopped()
    }

    pub(super) fn expected(m: &Move) -> &Place {
        match m.state {
            MoveState::BackSwitched | MoveState::Returned => &m.old,
            _ => &m.new,
        }
    }
}
