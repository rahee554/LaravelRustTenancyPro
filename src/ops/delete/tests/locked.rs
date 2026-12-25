//! A drop without a backup and the tenant's operation lock.

use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::ops::backup::{BackupError, BackupLocation, OperationLock};
use crate::ops::tenant_backup::LockTenantBeforeDrop;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tp-drop-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An admin that notes, for each drop, whether a restore could have started during it.
fn watched(folder: &Folder, fail: bool) -> (Admin, Arc<Mutex<Vec<bool>>>) {
    let mut admin = admin(vec![row("a", TenantStatus::Suspended, "t_a")]);
    admin.fail_drop = fail;
    let (free, dir) = (Arc::new(Mutex::new(Vec::new())), folder.0.clone());
    let seen = Arc::clone(&free);
    admin.during_drop = Some(Box::new(move |id| {
        let taken = OperationLock::acquire(&dir, id);
        seen.lock().unwrap().push(taken.is_ok());
    }));
    (admin, free)
}

fn free_again(folder: &Folder) {
    let id = TenantId::new("a").unwrap();
    drop(OperationLock::acquire(&folder.0, &id).expect("free after the drop"));
}

#[test]
fn no_restore_starts_while_a_tenant_is_dropped_without_a_backup() {
    for fail in [false, true] {
        let folder = Folder::new(&format!("now-{fail}"));
        let place = BackupLocation::Directory(folder.0.clone());
        let (admin, free) = watched(&folder, fail);
        let hook = LockTenantBeforeDrop::new(Some(&place));
        let done = run(drop_now(&admin, &hook, "a", Some("a")));
        assert_eq!(done.is_err(), fail);
        assert_eq!(*free.lock().unwrap(), [false], "held during the drop");
        free_again(&folder);
    }
    let folder = Folder::new("purge");
    let place = BackupLocation::Directory(folder.0.clone());
    let (admin, free) = watched(&folder, false);
    let schedule = Schedule::default();
    sched(&admin, &schedule, "a", Some("a"), 1).unwrap();
    let hook = LockTenantBeforeDrop::new(Some(&place));
    let due = NOW + SECS_PER_DAY;
    let out = run(purge_due(&admin, &schedule, &hook, due, true)).unwrap();
    assert!(matches!(out[0].outcome, PurgeOutcome::Purged(_)));
    assert_eq!(*free.lock().unwrap(), [false], "held during the purge");
    free_again(&folder);
}

#[test]
fn a_running_backup_or_restore_keeps_the_drop_out() {
    let folder = Folder::new("busy");
    let place = BackupLocation::Directory(folder.0.clone());
    let id = TenantId::new("a").unwrap();
    let running = OperationLock::acquire(&folder.0, &id).unwrap();
    let (admin, free) = watched(&folder, false);
    let hook = LockTenantBeforeDrop::new(Some(&place));
    let refused = run(drop_now(&admin, &hook, "a", Some("a"))).unwrap_err();
    assert!(matches!(&refused, DeleteError::NotDropped { cause, .. }
        if *cause == BackupError::Busy("a".to_owned()).to_string()));
    assert!(free.lock().unwrap().is_empty(), "the drop never started");
    drop(running);
    run(drop_now(&admin, &hook, "a", Some("a"))).expect("dropped when it is over");
}
