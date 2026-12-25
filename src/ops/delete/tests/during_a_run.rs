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

/// Two runs overlap: the other one drops the tenant while this one backs it up.
#[test]
fn a_tenant_another_run_dropped_meanwhile_is_not_reported_as_purged() {
    let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    let s = Schedule::default();
    sched(&a, &s, "a", Some("a"), 1).unwrap();
    let hook = Meanwhile(|| a.rows.lock().unwrap().clear());
    let out = run(purge_due(&a, &s, &hook, NOW + SECS_PER_DAY, true)).unwrap();
    assert_eq!(out[0].outcome, PurgeOutcome::SkippedMissing);
    assert!(a.dropped.lock().unwrap().is_empty());
}

/// `cancel` waits for a drop that holds the tenant's row; that drop then removes the tenant.
#[test]
fn cancelling_a_tenant_that_a_running_drop_removes_is_not_a_success() {
    struct Loses<'a>(&'a Admin, Schedule);
    impl DeletionSchedule for Loses<'_> {
        fn schedule<'a>(
            &'a self,
            id: &'a TenantId,
            at: u64,
        ) -> BoxFuture<'a, Result<(), BackendError>> {
            self.1.schedule(id, at)
        }
        fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
            self.0.rows.lock().unwrap().clear();
            self.1.cancel(id)
        }
        fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
            self.1.due(now)
        }
    }
    let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    let s = Loses(&a, Schedule::default());
    run(schedule_deletion(&a, &s, "a", Some("a"), 1, NOW)).unwrap();
    let out = run(cancel_deletion(&a, &s, "a"));
    assert!(
        matches!(&out, Err(DeleteError::Admin(AdminError::Unknown(id))) if id == "a"),
        "{out:?}"
    );
}

#[test]
fn a_failed_backup_says_how_to_finish_a_half_done_drop() {
    let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    let s = Schedule::default();
    sched(&a, &s, "a", Some("a"), 1).unwrap();
    let out = run(purge_due(&a, &s, &Hook(true), NOW + SECS_PER_DAY, true)).unwrap();
    assert!(
        out[0]
            .line()
            .contains("tenant:drop a --confirm=a --now --no-backup")
    );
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

/// A schedule whose entries cannot be removed, as when the central database is lost after the drop.
struct Stuck(Schedule);

impl DeletionSchedule for Stuck {
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        at: u64,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        self.0.schedule(id, at)
    }
    fn cancel<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(BackendError::new("central database lost")) })
    }
    fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
        self.0.due(now)
    }
}

/// The backup is all that is left of the tenant, so its path is never replaced by another note.
#[test]
fn a_schedule_that_stays_is_reported_next_to_the_backup() {
    let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    let s = Schedule::default();
    sched(&a, &s, "a", Some("a"), 1).unwrap();
    let due = NOW + SECS_PER_DAY;
    let out = run(purge_due(&a, &Stuck(s), &Hook(false), due, true)).unwrap();
    assert_eq!(*a.dropped.lock().unwrap(), ["a"]);
    let PurgeOutcome::Purged(Some(note)) = &out[0].outcome else {
        panic!("{out:?}")
    };
    assert_eq!(note, "backup a.sql; schedule entry remains");
}

/// A schedule in the central table, whose row changes right after the purge read it for the last
/// time (the third `due`), as when an operator cancels at that moment.
struct CancelledLast {
    inner: Schedule,
    looks: Mutex<u32>,
    central: bool,
}

impl DeletionSchedule for CancelledLast {
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        at: u64,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        self.inner.schedule(id, at)
    }
    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        self.inner.cancel(id)
    }
    fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
        Box::pin(async move {
            let due = self.inner.due(now).await?;
            let mut looks = self.looks.lock().unwrap();
            *looks += 1;
            if *looks == 3 {
                self.inner.0.lock().unwrap().clear();
            }
            Ok(due)
        })
    }
    fn in_central_table(&self) -> bool {
        self.central
    }
}

/// The admin's own answer under its lock is `NotDue` here, as `MysqlTenantAdmin` gives it.
#[test]
fn a_cancel_after_the_last_look_still_counts_when_the_drop_reads_the_row_itself() {
    let due = NOW + SECS_PER_DAY;
    for central in [true, false] {
        let a = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
        let s = CancelledLast {
            inner: Schedule::default(),
            looks: Mutex::default(),
            central,
        };
        run(schedule_deletion(&a, &s, "a", Some("a"), 1, NOW)).unwrap();
        *a.rechecks.lock().unwrap() = Some(DueDrop::NotDue);
        let hook = Counted::default();
        let out = run(purge_due(&a, &s, &hook, due, true)).unwrap();
        assert_eq!(*s.looks.lock().unwrap(), 3, "cancelled after the last look");
        if central {
            assert_eq!(out[0].outcome, PurgeOutcome::SkippedUnscheduled);
            assert!(a.dropped.lock().unwrap().is_empty());
        } else {
            // The control, and the documented limit of an application's own schedule.
            assert_eq!(out[0].outcome, PurgeOutcome::Purged(None));
        }
        assert_eq!(*hook.0.lock().unwrap(), ["before a", "after a"]);
    }
}

/// Records its calls; the second `before_drop` fails.
#[derive(Default)]
struct Counted(Mutex<Vec<String>>);

impl BeforeDrop for Counted {
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async move {
            let mut calls = self.0.lock().unwrap();
            calls.push(format!("before {id}"));
            if calls.len() > 2 {
                return Err(BackendError::new("no backup"));
            }
            Ok(None)
        })
    }
    fn after_drop(&self, id: &TenantId) {
        self.0.lock().unwrap().push(format!("after {id}"));
    }
}

/// The hook holds the tenant's lock until `after_drop`, so it must come after every way out.
#[test]
fn the_hook_is_told_when_each_drop_is_over_however_it_ended() {
    let mut a = admin(vec![
        row("a", TenantStatus::Suspended, "t_a"),
        row("b", TenantStatus::Suspended, "t_b"),
    ]);
    a.fail_drop = true;
    let s = Schedule::default();
    sched(&a, &s, "a", Some("a"), 1).unwrap();
    sched(&a, &s, "b", Some("b"), 1).unwrap();
    let hook = Counted::default();
    let stopping = StopBeforeDrop {
        inner: &hook,
        stop: crate::ops::backup::StopFlag::default(),
    };
    let out = run(purge_due(&a, &s, &stopping, NOW + SECS_PER_DAY, true)).unwrap();
    assert!(matches!(out[0].outcome, PurgeOutcome::DropFailed(_)));
    assert!(matches!(out[1].outcome, PurgeOutcome::HookFailed(_)));
    assert_eq!(
        *hook.0.lock().unwrap(),
        ["before a", "after a", "before b", "after b"]
    );
}
