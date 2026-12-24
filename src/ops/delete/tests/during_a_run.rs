//! What an operator changes while a purge is backing tenants up still counts.

use super::*;

/// A hook during which someone else changes the schedule.
struct Meanwhile<F>(F);

impl<F: Fn() + Send + Sync> BeforeDrop for Meanwhile<F> {
    fn before_drop<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async move {
            (self.0)();
            Ok(None)
        })
    }
}

#[test]
fn a_tenant_cancelled_or_moved_during_the_run_is_not_dropped() {
    let rows = || {
        ["a", "z"]
            .map(|id| row(id, TenantStatus::Suspended, &format!("t_{id}")))
            .to_vec()
    };
    let due = NOW + SECS_PER_DAY;
    for moved in [false, true] {
        for during in ["a", "z"] {
            let (a, s) = (admin(rows()), Schedule::default());
            sched(&a, &s, "a", Some("a"), 1).unwrap();
            sched(&a, &s, "z", Some("z"), 1).unwrap();
            let hook = Meanwhile(|| {
                if moved {
                    run(schedule_deletion(&a, &s, during, Some(during), 30, due)).unwrap();
                } else if run(cancel_deletion(&a, &s, during)).is_err() {
                    panic!("cancelled twice");
                }
            });
            let out = run(purge_due(&a, &s, &hook, due, true)).unwrap();
            let skipped: Vec<_> = out
                .iter()
                .filter(|e| e.outcome == PurgeOutcome::SkippedUnscheduled)
                .map(|e| e.id.as_str())
                .collect();
            assert_eq!(skipped, [during]);
            let other = if during == "a" { "z" } else { "a" };
            assert_eq!(*a.dropped.lock().unwrap(), [other]);
        }
    }
}

/// Two runs overlap: the other one dropped the tenant and an operator made it again.
#[test]
fn a_tenant_made_again_during_the_run_is_not_dropped() {
    let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    let s = Schedule::default();
    sched(&a, &s, "a", Some("a"), 1).unwrap();
    let hook = Meanwhile(|| {
        s.0.lock().unwrap().clear();
        a.rows.lock().unwrap()[0] = row("a", TenantStatus::Inactive, "t_a");
    });
    let out = run(purge_due(&a, &s, &hook, NOW + SECS_PER_DAY, true)).unwrap();
    assert_eq!(out[0].outcome, PurgeOutcome::SkippedUnscheduled);
    assert!(a.dropped.lock().unwrap().is_empty());
}

#[test]
fn a_failed_backup_says_how_to_finish_a_half_done_drop() {
    let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    let s = Schedule::default();
    sched(&a, &s, "a", Some("a"), 1).unwrap();
    let out = run(purge_due(&a, &s, &Hook(true), NOW + SECS_PER_DAY, true)).unwrap();
    assert!(out[0].line().contains("tenant:drop a --confirm=a"));
}

/// Another operator activates the tenant while its schedule is being saved.
#[test]
fn scheduling_a_tenant_that_becomes_active_meanwhile_is_taken_back() {
    struct Activates<'a>(&'a Admin, Schedule);
    impl DeletionSchedule for Activates<'_> {
        fn schedule<'a>(
            &'a self,
            id: &'a TenantId,
            at: u64,
        ) -> BoxFuture<'a, Result<(), BackendError>> {
            self.0.rows.lock().unwrap()[0].status = TenantStatus::Active;
            self.1.schedule(id, at)
        }
        fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
            self.1.cancel(id)
        }
        fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
            self.1.due(now)
        }
    }
    let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    let s = Activates(&a, Schedule::default());
    assert!(run(schedule_deletion(&a, &s, "a", Some("a"), 1, NOW)).is_err());
    assert!(run(s.due(u64::MAX)).unwrap().is_empty());
}
