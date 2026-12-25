//! Ctrl-C during `tenant:purge-due`: once the flag is set, no further tenant is dropped.

use super::*;
use crate::ops::backup::StopFlag;

const DUE: u64 = NOW + SECS_PER_DAY;

/// Suspended tenants `a` and `b`, both due at [`DUE`].
fn two_due() -> (Admin, Schedule) {
    let rows = ["a", "b"].map(|id| row(id, TenantStatus::Suspended, &format!("t_{id}")));
    let (a, s) = (admin(rows.to_vec()), Schedule::default());
    sched(&a, &s, "a", Some("a"), 1).unwrap();
    sched(&a, &s, "b", Some("b"), 1).unwrap();
    (a, s)
}

fn cancelled(entry: &PurgeEntry) -> bool {
    entry.failed()
        && matches!(&entry.outcome, PurgeOutcome::HookFailed(why) if why.contains("cancelled"))
}

/// The signal arrives after `a` was dropped, while its schedule is cleared.
struct SignalAfterDrop(Schedule, StopFlag);

impl DeletionSchedule for SignalAfterDrop {
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        at: u64,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        self.0.schedule(id, at)
    }
    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        self.1.stop();
        self.0.cancel(id)
    }
    fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
        self.0.due(now)
    }
}

#[test]
fn a_stopped_purge_without_a_backup_drops_nothing_more() {
    let (a, s) = two_due();
    let stop = StopFlag::default();
    let s = SignalAfterDrop(s, stop.clone());
    let hook = StopBeforeDrop {
        inner: &NoBackup,
        stop,
    };
    let out = run(purge_due(&a, &s, &hook, DUE, true)).unwrap();
    assert!(matches!(out[0].outcome, PurgeOutcome::Purged(_)), "{out:?}");
    assert!(cancelled(&out[1]), "{out:?}");
    assert_eq!(*a.dropped.lock().unwrap(), ["a"]);
    let left = run(s.due(DUE)).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id.as_str(), "b", "still scheduled");
}

/// The signal arrives during the hook, which succeeds anyway.
struct SignalDuring(StopFlag);

impl BeforeDrop for SignalDuring {
    fn before_drop<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        self.0.stop();
        Box::pin(async { Ok(None) })
    }
}

#[test]
fn a_signal_during_the_hook_stops_that_drop_and_the_rest() {
    let (a, s) = two_due();
    let stop = StopFlag::default();
    let inner = SignalDuring(stop.clone());
    let hook = StopBeforeDrop {
        inner: &inner,
        stop,
    };
    let out = run(purge_due(&a, &s, &hook, DUE, true)).unwrap();
    assert!(out.len() == 2 && out.iter().all(cancelled), "{out:?}");
    assert!(a.dropped.lock().unwrap().is_empty());
}
