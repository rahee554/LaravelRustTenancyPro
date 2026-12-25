//! What the runner asks before an item starts and while it runs.

use std::time::Duration;

use futures_util::future::{Either, select};
use laravel::db::Connection;

use crate::admin_console::directory::role_of;
use crate::admin_console::role::AdminRole;
use crate::admin_console::store::jobs as store;
use crate::admin_console::{audit_log, now};
use crate::backend::BoxFuture;
use crate::ops::backup::StopFlag;

/// Why an item does not run: the status it gets and the words shown.
pub(crate) type Skip = (&'static str, &'static str);

pub(crate) async fn cancel_asked(conn: &Connection, id: &str) -> laravel::Result<bool> {
    Ok(store::find(conn, id)
        .await?
        .is_none_or(|job| job.cancel_at.is_some() || !store::is_open(&job.status)))
}

/// Writes the heartbeat, so that many short items do not look like a lost job, then says whether
/// the next item may run. The operator who started the job must still have the role `least`.
pub(crate) async fn before_item(
    conn: &Connection,
    id: &str,
    actor: &str,
    least: AdminRole,
    stop_after_failure: bool,
) -> laravel::Result<Option<Skip>> {
    store::beat(conn, id, now()).await?;
    if cancel_asked(conn, id).await? {
        return Ok(Some((store::CANCELLED, "Cancelled before it started.")));
    }
    if role_of(actor).await?.is_none_or(|role| role < least) {
        let words = "Cancelled: whoever started this job may no longer do it.";
        return Ok(Some((store::CANCELLED, words)));
    }
    Ok(stop_after_failure.then_some((store::SKIPPED, "Not run: an earlier tenant failed.")))
}

/// Runs `work` to its end. Every `tick`, `look` writes the heartbeat and says whether to cancel.
/// A failure of `look` is logged and no more: dropping work half-way can lose data.
pub(crate) async fn follow<'a, T>(
    work: impl Future<Output = T>,
    tick: Duration,
    stop: &StopFlag,
    mut look: impl FnMut() -> BoxFuture<'a, laravel::Result<bool>>,
) -> T {
    let mut work = std::pin::pin!(work);
    loop {
        if let Ok(result) = laravel::task::timeout(tick, work.as_mut()).await {
            return result;
        }
        // Together: `look` may wait for a connection or a lock that the work holds.
        match select(work.as_mut(), look()).await {
            Either::Left((result, _)) => return result,
            Either::Right((Ok(true), _)) => stop.stop(),
            Either::Right((Ok(false), _)) => {}
            Either::Right((Err(error), _)) => audit_log::log_failure("job watch", &error),
        }
    }
}
