//! Copy a tenant, or move its database to another engine (ADR-0012, part B).
//!
//! [`convert`] is what `tenant:convert` does and [`copy`] is `tenant:copy`. Both work from
//! application code too, for example as a job of an admin console, with a [`StopFlag`] and a
//! callback for the progress. Call them from code that only an administrator can reach; neither
//! checks who is asking.
//!
//! # The order
//!
//! 1. Everything is checked while the tenant works: the new server, the name, the migrations, and
//!    every value of the current database. What cannot be carried over is refused here.
//! 2. The tenant goes into maintenance and its jobs and seeders wait.
//! 3. The new database is made and migrated.
//! 4. Every row is copied while the current database is locked against writes.
//! 5. The new database is verified: rows and content of every table, foreign keys, next ids, a row
//!    written and rolled back through the tenant's own login. The current one is read once more, to
//!    show that nothing changed.
//! 6. The tenant's record is changed, together with the journal, in one central transaction.
//! 7. The tenant is opened the way a request does and leaves maintenance.
//!
//! The old database stays. [`back`] returns to it, and [`discard_old`] removes it after a backup.
//! Whatever stops a move before step 6 leaves the tenant on its database as it was. The journal
//! (`tenant_moves`) says after a crash what is left to do: run the same call again, or [`abort`].
//!
//! # What the application must have
//!
//! - The package's central migrations, and [`TenancyServiceProvider`](crate::TenancyServiceProvider)
//!   with `with_http`: it puts the maintenance check in front of the tenant routes. That is how
//!   visitors are stopped and how a server learns that a tenant moved. Without it nothing is begun.
//!   An application whose routes run `InitializeTenancy` themselves registers the
//!   `MaintenanceCache` they use with `app.instance(cache.clone())`, and so vouches for those
//!   routes.
//! - A resolver step of the application's own that keeps tenant records must forget them when a
//!   tenant moves; `InitializeTenancy` does.
//! - Both engines in the registered [`TenantEngines`](crate::TenantEngines), and a stack for the
//!   new one: `MysqlTenancy`, `PostgresTenancy`, or a SQLite directory. The registered
//!   `TenancyBackend` and `TenantAdmin` must serve the new engine too.
//! - A [`MoveOptions::drain`] longer than the maintenance cache's lifetime (30 seconds by default)
//!   and the longest request. A request that runs longer waits for the lock on the old database and
//!   then writes there; [`discard_old`] finds that out before anything is removed.

mod error;
mod evidence;
mod files;
mod fill;
pub(crate) mod guard;
mod journal;
mod journal_steps;
mod keep;
#[cfg(test)]
mod model;
#[cfg(test)]
mod model_tests;
mod names;
mod options;
pub(crate) mod place;
mod report;
pub(crate) mod server;
mod source;
mod state;
mod steps;
mod switch;
mod wired;
mod work;
mod world;

use std::sync::Mutex;

use tokio::sync::Mutex as AsyncMutex;

pub use error::{MoveError, MoveResult};
pub use options::{Control, MoveOptions, MoveProgress, NOT_COPIED};
pub use report::{BackReport, MovePlan, MoveReport};
pub use state::{Kept, MoveState};

use crate::domain::Domain;
use crate::pool::ConnectionEngine;
use crate::tenant::TenantId;
pub use crate::transfer::TransferProgress;
use work::{Ask, Work};

async fn work<'a>(
    tenant: &TenantId,
    ask: Ask,
    options: &'a MoveOptions,
    control: &Control<'a>,
) -> MoveResult<Work<'a>> {
    Ok(Work {
        central: central().await?,
        tenant: tenant.clone(),
        places: server::Places::registered().await?,
        ask,
        options,
        run: names::random(32)?,
        stop: control.stop.clone(),
        tell: control.tell,
        plan: Mutex::new(None),
        held: AsyncMutex::new(None),
    })
}

async fn central() -> MoveResult<String> {
    crate::request_path::central_name()
        .await
        .map_err(|_| MoveError::failed("the central connection could not be looked up"))
}

/// Checks a conversion of `tenant` to `to` and changes nothing: `tenant:convert --dry-run`.
///
/// # Errors
///
/// [`MoveError::Refused`] says what cannot be carried over.
pub async fn check_convert(
    tenant: &TenantId,
    to: ConnectionEngine,
    options: &MoveOptions,
    control: &Control<'_>,
) -> MoveResult<MovePlan> {
    let work = work(tenant, Ask::Convert { to }, options, control).await?;
    Ok(MovePlan::of(&work.look().await?.plan))
}

/// Moves `tenant` to a new database on `to`, or finishes the move a crashed run left behind.
///
/// # Errors
///
/// [`MoveError`]; its text says which database the tenant is on.
pub async fn convert(
    tenant: &TenantId,
    to: ConnectionEngine,
    options: &MoveOptions,
    control: &Control<'_>,
) -> MoveResult<MoveReport> {
    let work = work(tenant, Ask::Convert { to }, options, control).await?;
    steps::run(&work).await.map(|m| MoveReport::of(&m))
}

fn copy_ask(from: &TenantId, domain: &Domain, to: Option<ConnectionEngine>) -> Ask {
    Ask::Copy {
        from: from.clone(),
        domain: domain.as_str().to_owned(),
        to,
    }
}

/// Checks a copy and changes nothing: `tenant:copy --dry-run`.
///
/// # Errors
///
/// [`MoveError::Refused`] says what cannot be copied.
pub async fn check_copy(
    from: &TenantId,
    new: &TenantId,
    domain: &Domain,
    to: Option<ConnectionEngine>,
    options: &MoveOptions,
    control: &Control<'_>,
) -> MoveResult<MovePlan> {
    let work = work(new, copy_ask(from, domain, to), options, control).await?;
    Ok(MovePlan::of(&work.look().await?.plan))
}

/// Makes the tenant `new`, with `domain`, from the data, modules and settings `from` has at one
/// moment. `from` goes on working. The new tenant is inactive, like one that `tenant:create`
/// made. [`MoveOptions::with_files`] also copies its stored files.
///
/// # Errors
///
/// [`MoveError`]; nothing of the new tenant is left.
pub async fn copy(
    from: &TenantId,
    new: &TenantId,
    domain: &Domain,
    to: Option<ConnectionEngine>,
    options: &MoveOptions,
    control: &Control<'_>,
) -> MoveResult<MoveReport> {
    if from == new {
        return Err(MoveError::refused("a copy needs an id of its own"));
    }
    let work = work(new, copy_ask(from, domain, to), options, control).await?;
    steps::run(&work).await.map(|m| MoveReport::of(&m))
}

/// The last move of `tenant`.
///
/// # Errors
///
/// [`MoveError::Failed`] when the journal cannot be read.
pub async fn status(tenant: &TenantId) -> MoveResult<Option<MoveReport>> {
    let found = journal::latest(&central().await?, tenant).await?;
    Ok(found.as_ref().map(MoveReport::of))
}

/// Undoes a move that has not switched, and finishes one that has. While another run is at work
/// on the move, that run is asked to stop, and the error says so.
///
/// # Errors
///
/// [`MoveError`]; also when there is nothing to abort.
pub async fn abort(
    tenant: &TenantId,
    options: &MoveOptions,
    control: &Control<'_>,
) -> MoveResult<MoveReport> {
    let work = work(tenant, Ask::Existing, options, control).await?;
    let done = steps::abort(&work).await;
    if let Err(MoveError::Refused(_)) = &done
        && let Some(m) = journal::latest(&work.central, tenant).await?
        && !m.state.has_ended()
        && m.run != work.run
        && m.beat_at > 0
        && journal_steps::ask_to_stop(&work.central, &m).await?
    {
        return Err(MoveError::refused(
            "another run is working on this move; it was asked to stop, and undoes what it did \
             within a minute. If that process is gone, run this again after two minutes",
        ));
    }
    done.map(|m| MoveReport::of(&m))
}

/// What going back to the old database would lose, in rows per table. Read only.
///
/// # Errors
///
/// [`MoveError::Refused`] when there is no old database to go back to.
pub async fn check_back(tenant: &TenantId, options: &MoveOptions) -> MoveResult<BackReport> {
    let control = Control::default();
    let work = work(tenant, Ask::Existing, options, &control).await?;
    report::what_back_loses(&work).await
}

/// Puts `tenant` back on its old database. Everything written since the move is lost to the
/// tenant; [`check_back`] says how much. The new database is kept until [`discard_old`].
///
/// # Errors
///
/// [`MoveError`]; its text says which database the tenant is on.
pub async fn back(
    tenant: &TenantId,
    options: &MoveOptions,
    control: &Control<'_>,
) -> MoveResult<MoveReport> {
    let work = work(tenant, Ask::Existing, options, control).await?;
    let before = journal::latest(&work.central, tenant).await?;
    if before.is_some_and(|m| matches!(m.state, MoveState::Done | MoveState::Switched)) {
        let cache = wired::maintenance(&work.central).await?;
        wired::drain_is_enough(&cache, options.drain)?;
    }
    steps::back(&work).await.map(|m| MoveReport::of(&m))
}

/// Backs up the database a finished move kept, then removes it with its login.
///
/// # Errors
///
/// [`MoveError`]. Without a backup nothing is removed.
pub async fn discard_old(
    tenant: &TenantId,
    options: &MoveOptions,
    control: &Control<'_>,
) -> MoveResult<MoveReport> {
    let work = work(tenant, Ask::Existing, options, control).await?;
    steps::discard(&work).await.map(|m| MoveReport::of(&m))
}
