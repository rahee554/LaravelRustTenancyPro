//! The backup before a scheduled drop, on any engine.

use std::sync::{Arc, Mutex, PoisonError};

use super::TenantBackups;
use crate::backend::{BackendError, BoxFuture};
use crate::ops::backup::OperationLock;
use crate::ops::delete::BeforeDrop;
use crate::tenant::{DatabaseName, TenantId};

/// Backs the tenant up before it is dropped. A backup that fails stops the drop, whatever the
/// engine, so nothing is dropped without one, and so does a tenant whose backup `tenant:restore`
/// could not put back. The file stays where it is: dropping a tenant never removes its backups.
///
/// The tenant's lock is held until the drop has returned, so no restore starts in between. On
/// PostgreSQL that is the lock file only: a session in the database would make its `DROP DATABASE`
/// fail. A restore on another server that starts in that moment is such a session itself.
pub struct BackupTenantBeforeDrop<'a> {
    backups: TenantBackups<'a>,
    unix_secs: u64,
    held: Mutex<Option<Arc<OperationLock>>>,
}

impl<'a> BackupTenantBeforeDrop<'a> {
    /// `unix_secs` is the time in the names of the backup files.
    pub fn new(backups: TenantBackups<'a>, unix_secs: u64) -> Self {
        Self {
            backups,
            unix_secs,
            held: Mutex::default(),
        }
    }

    fn hold(&self, lock: Option<Arc<OperationLock>>) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = lock;
    }
}

impl BeforeDrop for BackupTenantBeforeDrop<'_> {
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async move {
            let (report, lock) = self
                .backups
                .backup_and_hold(id.as_str(), self.unix_secs, true)
                .await
                .map_err(|e| BackendError::new(e.to_string()))?;
            if report.database != database.as_str() {
                return Err(BackendError::new(
                    "the backup is of another database than the tenant record names",
                ));
            }
            self.hold(Some(lock));
            let mut note = format!("backup {}", report.file.display());
            if let Some(warning) = &report.warning {
                note.push_str(&format!("; warning: {warning}"));
            }
            Ok(Some(note))
        })
    }

    fn after_drop(&self, _: &TenantId) {
        self.hold(None);
    }
}
