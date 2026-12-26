use std::sync::Mutex;

use super::*;

mod during_a_run;
mod locked;
mod other_database;
mod stopped;

use crate::ops::admin::{DueDrop, NewTenant, TenantSummary};
use crate::tenant::TenantStatus;

const NOW: u64 = 1_000_000;

type Look = Box<dyn Fn(&TenantId) + Send + Sync>;

struct Admin {
    rows: Mutex<Vec<TenantSummary>>,
    dropped: Mutex<Vec<String>>,
    fail_drop: bool,
    /// What `drop_due_tenant` finds in the schedule's row; `None`: it is still due.
    rechecks: Mutex<Option<DueDrop>>,
    /// Called while the tenant is dropped.
    during_drop: Option<Look>,
}

fn row(id: &str, status: TenantStatus, db: &str) -> TenantSummary {
    TenantSummary {
        id: TenantId::new(id).unwrap(),
        status,
        domains: vec![format!("{id}.x.com")],
        host: "h".into(),
        database: DatabaseName::new(db).unwrap(),
    }
}

fn no<T>() -> BoxFuture<'static, Result<T, BackendError>> {
    Box::pin(async { Err(BackendError::new("unused")) })
}

impl TenantAdmin for Admin {
    fn central_database(&self) -> &str {
        "central"
    }
    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>> {
        no()
    }
    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>> {
        Box::pin(async move {
            Ok(self
                .rows
                .lock()
                .unwrap()
                .iter()
                .find(|r| &r.id == id)
                .cloned())
        })
    }
    fn reserve<'a>(&'a self, _: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>> {
        no()
    }
    fn provisioning<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, Result<bool, BackendError>> {
        no()
    }
    fn database_exists<'a>(
        &'a self,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        no()
    }
    fn create_database<'a>(&'a self, _: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>> {
        no()
    }
    fn migrate_database<'a>(&'a self, _: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>> {
        no()
    }
    fn finish_create<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        no()
    }
    fn drop_database<'a>(&'a self, _: &'a DatabaseName) -> BoxFuture<'a, Result<(), BackendError>> {
        no()
    }
    fn release<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        no()
    }
    fn drop_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async move {
            if let Some(look) = &self.during_drop {
                look(id);
            }
            if self.fail_drop {
                return Err(BackendError::new("drop exploded"));
            }
            let mut rows = self.rows.lock().unwrap();
            let Some(at) = rows.iter().position(|r| &r.id == id) else {
                return Ok(false);
            };
            rows.remove(at);
            self.dropped.lock().unwrap().push(id.to_string());
            Ok(true)
        })
    }
    fn drop_due_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
        _: u64,
    ) -> BoxFuture<'a, Result<DueDrop, BackendError>> {
        Box::pin(async move {
            let found = *self.rechecks.lock().unwrap();
            if let Some(found) = found {
                return Ok(found);
            }
            let dropped = self.drop_tenant(id, database).await?;
            Ok(if dropped {
                DueDrop::Dropped
            } else {
                DueDrop::Gone
            })
        })
    }
}

#[derive(Default)]
struct Schedule(Mutex<Vec<ScheduledDeletion>>);

impl DeletionSchedule for Schedule {
    fn schedule<'a>(
        &'a self,
        id: &'a TenantId,
        at: u64,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            let mut v = self.0.lock().unwrap();
            v.retain(|s| &s.id != id);
            v.push(ScheduledDeletion {
                id: id.clone(),
                purge_after: at,
            });
            Ok(())
        })
    }
    fn cancel<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.0.lock().unwrap().retain(|s| &s.id != id);
            Ok(())
        })
    }
    fn due(&self, now: u64) -> BoxFuture<'_, Result<Vec<ScheduledDeletion>, BackendError>> {
        Box::pin(async move {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.purge_after <= now)
                .cloned()
                .collect())
        })
    }
}

struct Hook(bool);

impl BeforeDrop for Hook {
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async move {
            if self.0 {
                Err(BackendError::new("dump failed"))
            } else {
                Ok(Some(format!("backup {id}.sql")))
            }
        })
    }
}

fn admin(rows: Vec<TenantSummary>) -> Admin {
    Admin {
        rows: Mutex::new(rows),
        dropped: Mutex::default(),
        fail_drop: false,
        rechecks: Mutex::default(),
        during_drop: None,
    }
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

fn sched(
    a: &Admin,
    s: &Schedule,
    id: &str,
    confirm: Option<&str>,
    days: u32,
) -> Result<u64, DeleteError> {
    run(schedule_deletion(a, s, id, confirm, days, NOW))
}

#[test]
fn schedule_refuses_without_confirm_active_central_unknown_and_bad_grace() {
    let a = admin(vec![
        row("old", TenantStatus::Suspended, "t_old"),
        row("live", TenantStatus::Active, "t_live"),
        row("evil", TenantStatus::Blocked, "CENTRAL"),
    ]);
    let s = Schedule::default();
    assert!(sched(&a, &s, "old", None, 30).is_err());
    assert!(sched(&a, &s, "old", Some("OLD"), 30).is_err());
    assert!(matches!(
        sched(&a, &s, "old", Some("old"), 0),
        Err(DeleteError::BadGrace(0))
    ));
    assert!(sched(&a, &s, "old", Some("old"), MAX_GRACE_DAYS + 1).is_err());
    assert!(matches!(
        sched(&a, &s, "live", Some("live"), 30),
        Err(DeleteError::Admin(AdminError::Active(_)))
    ));
    assert!(sched(&a, &s, "evil", Some("evil"), 30).is_err());
    assert!(sched(&a, &s, "ghost", Some("ghost"), 30).is_err());
    assert!(s.0.lock().unwrap().is_empty());
    let at = sched(&a, &s, "old", Some("old"), 7).unwrap();
    assert_eq!(at, NOW + 7 * SECS_PER_DAY);
    assert!(
        a.dropped.lock().unwrap().is_empty(),
        "scheduling drops nothing"
    );
}

#[test]
fn dry_run_is_the_default_and_writes_nothing() {
    let a = admin(vec![row("old", TenantStatus::Suspended, "t_old")]);
    let s = Schedule::default();
    sched(&a, &s, "old", Some("old"), 1).unwrap();
    let early = run(purge_due(&a, &s, &Hook(false), NOW, true)).unwrap();
    assert!(early.is_empty(), "grace period not over");
    let late = NOW + SECS_PER_DAY;
    let out = run(purge_due(&a, &s, &Hook(false), late, false)).unwrap();
    assert_eq!(out[0].outcome, PurgeOutcome::WouldPurge);
    assert!(a.dropped.lock().unwrap().is_empty());
    assert_eq!(s.0.lock().unwrap().len(), 1);
    // The dry run says what an execute run would skip, and still writes nothing.
    a.rows.lock().unwrap()[0].status = TenantStatus::Active;
    let out = run(purge_due(&a, &s, &Hook(false), late, false)).unwrap();
    assert_eq!(out[0].outcome, PurgeOutcome::SkippedActive);
    assert_eq!(s.0.lock().unwrap().len(), 1);
}

#[test]
fn execute_backs_up_then_drops_then_clears_the_schedule() {
    let a = admin(vec![row("old", TenantStatus::Suspended, "t_old")]);
    let s = Schedule::default();
    sched(&a, &s, "old", Some("old"), 1).unwrap();
    let out = run(purge_due(&a, &s, &Hook(false), NOW + SECS_PER_DAY, true)).unwrap();
    assert_eq!(
        out[0].outcome,
        PurgeOutcome::Purged(Some("backup old.sql".into()))
    );
    assert_eq!(*a.dropped.lock().unwrap(), ["old"]);
    assert!(s.0.lock().unwrap().is_empty());
}

#[test]
fn a_failed_backup_means_no_drop_and_the_schedule_stays() {
    let a = admin(vec![row("old", TenantStatus::Suspended, "t_old")]);
    let s = Schedule::default();
    sched(&a, &s, "old", Some("old"), 1).unwrap();
    let out = run(purge_due(&a, &s, &Hook(true), NOW + SECS_PER_DAY, true)).unwrap();
    assert!(matches!(out[0].outcome, PurgeOutcome::HookFailed(_)));
    assert!(out[0].failed());
    assert!(a.dropped.lock().unwrap().is_empty());
    assert_eq!(s.0.lock().unwrap().len(), 1);
}

#[test]
fn a_tenant_reactivated_after_scheduling_is_never_dropped() {
    let a = admin(vec![row("old", TenantStatus::Suspended, "t_old")]);
    let s = Schedule::default();
    sched(&a, &s, "old", Some("old"), 1).unwrap();
    a.rows.lock().unwrap()[0].status = TenantStatus::Active;
    let out = run(purge_due(&a, &s, &Hook(false), NOW + SECS_PER_DAY, true)).unwrap();
    assert_eq!(out[0].outcome, PurgeOutcome::SkippedActive);
    assert!(a.dropped.lock().unwrap().is_empty());
    assert!(
        s.0.lock().unwrap().is_empty(),
        "the stale schedule is cancelled"
    );
}

#[test]
fn central_database_and_missing_tenants_are_skipped_and_failures_do_not_stop_others() {
    let a = admin(vec![
        row("evil", TenantStatus::Blocked, "central"),
        row("good", TenantStatus::Blocked, "t_good"),
    ]);
    let s = Schedule::default();
    for id in ["evil", "ghost", "good"] {
        run(s.schedule(&TenantId::new(id).unwrap(), 1)).unwrap();
    }
    let out = run(purge_due(&a, &s, &Hook(false), NOW, true)).unwrap();
    let kinds: Vec<_> = out.iter().map(|e| e.outcome.clone()).collect();
    assert_eq!(kinds[0], PurgeOutcome::SkippedCentral);
    assert_eq!(kinds[1], PurgeOutcome::SkippedMissing);
    assert_eq!(
        kinds[2],
        PurgeOutcome::Purged(Some("backup good.sql".into()))
    );
    assert_eq!(*a.dropped.lock().unwrap(), ["good"]);
}

#[test]
fn a_failed_drop_is_reported_and_stays_scheduled_for_retry() {
    let mut a = admin(vec![row("old", TenantStatus::Suspended, "t_old")]);
    a.fail_drop = true;
    let s = Schedule::default();
    sched(&a, &s, "old", Some("old"), 1).unwrap();
    let out = run(purge_due(&a, &s, &Hook(false), NOW + SECS_PER_DAY, true)).unwrap();
    assert!(matches!(&out[0].outcome, PurgeOutcome::DropFailed(m) if m.contains("exploded")));
    assert_eq!(s.0.lock().unwrap().len(), 1);
}

#[test]
fn cancel_removes_the_schedule_and_unknown_tenants_error() {
    let a = admin(vec![row("old", TenantStatus::Suspended, "t_old")]);
    let s = Schedule::default();
    sched(&a, &s, "old", Some("old"), 1).unwrap();
    run(cancel_deletion(&a, &s, "old")).unwrap();
    assert!(s.0.lock().unwrap().is_empty());
    assert!(run(cancel_deletion(&a, &s, "ghost")).is_err());
}
