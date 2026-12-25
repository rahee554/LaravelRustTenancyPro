//! What runs before a tenant is dropped, on any engine: its lock, and the backup.

use std::sync::{Arc, Mutex, PoisonError};

use super::TenantBackups;
#[cfg(feature = "laravel")]
use super::scoped::{FileLimits, ScopedBackupReport, ScopedBackups};
use crate::backend::{BackendError, BoxFuture};
#[cfg(feature = "laravel")]
use crate::ops::backup::BackupScope;
use crate::ops::backup::{BackupError, BackupLocation, OperationLock};
use crate::ops::delete::BeforeDrop;
use crate::tenant::{DatabaseName, TenantId};
#[cfg(feature = "laravel")]
use crate::tenant_folder::TenantFolders;

/// Backs the tenant up before it is dropped: its database, and with
/// [`with_files`](Self::with_files) its files too, which `tenant:purge-due` and `tenant:drop --now`
/// ask for. A backup that fails stops the drop, whatever the engine, so nothing is dropped without
/// one, and so does a tenant whose backup `tenant:restore` could not put back. The file stays where it is: dropping a tenant never removes its backups.
/// After the drop the rest of the tenant's folder goes, when its files are in the backup
/// (`ScopedBackups::remove_folder`).
///
/// The tenant's lock is held until the drop has returned, so no restore starts in between. On
/// PostgreSQL that is the lock file only: a session in the database would make its `DROP DATABASE`
/// fail. A restore on another server that starts in that moment is such a session itself.
pub struct BackupTenantBeforeDrop<'a> {
    backups: TenantBackups<'a>,
    unix_secs: u64,
    #[cfg(feature = "laravel")]
    files: Option<(TenantFolders, FileLimits)>,
    /// The backup of both that was just made.
    #[cfg(feature = "laravel")]
    saved: Mutex<Option<ScopedBackupReport>>,
    held: Mutex<Option<Arc<OperationLock>>>,
}

impl<'a> BackupTenantBeforeDrop<'a> {
    /// `unix_secs` is the time in the names of the backup files.
    pub fn new(backups: TenantBackups<'a>, unix_secs: u64) -> Self {
        Self {
            backups,
            unix_secs,
            #[cfg(feature = "laravel")]
            files: None,
            #[cfg(feature = "laravel")]
            saved: Mutex::default(),
            held: Mutex::default(),
        }
    }

    /// Also saves the tenant's files, which are in `folders`. When they cannot be saved, the tenant is
    /// not dropped.
    #[cfg(feature = "laravel")]
    pub fn with_files(mut self, folders: TenantFolders, limits: FileLimits) -> Self {
        self.files = Some((folders, limits));
        self
    }

    #[cfg(feature = "laravel")]
    fn scoped(&self, folders: &TenantFolders, limits: FileLimits) -> ScopedBackups<'a> {
        ScopedBackups {
            database: self.backups.clone(),
            folders: Some(folders.clone()),
            limits,
        }
    }

    /// The backup: the name of its database, the note for the report, and the lock.
    async fn save(&self, id: &str) -> Result<(String, String, Arc<OperationLock>), BackupError> {
        #[cfg(feature = "laravel")]
        if let Some((folders, limits)) = &self.files {
            let scoped = self.scoped(folders, *limits);
            let made = scoped.backup_and_hold(id, BackupScope::Both, self.unix_secs, true);
            let (report, lock) = made.await?;
            let mut note = format!(
                "backup of the database and {} {}",
                report.files.unwrap_or_default(),
                report.file.display()
            );
            for warning in &report.warnings {
                note.push_str(&format!("; warning: {warning}"));
            }
            note.push_str(&format!("; {}", super::scoped::ONLY_LOCAL));
            let database = report.database.clone();
            *self.saved.lock().unwrap_or_else(PoisonError::into_inner) = Some(report);
            return Ok((database, note, lock));
        }
        let made = self.backups.backup_and_hold(id, self.unix_secs, true);
        let (report, lock) = made.await?;
        let mut note = format!("backup {}", report.file.display());
        if let Some(warning) = &report.warning {
            note.push_str(&format!("; warning: {warning}"));
        }
        note.push_str("; the tenant's files are not in it and stay in its folder");
        Ok((report.database, note, lock))
    }

    #[cfg(feature = "laravel")]
    fn lock(&self) -> Option<Arc<OperationLock>> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.clone()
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
            let saved = self.save(id.as_str()).await;
            let (saved, note, lock) = saved.map_err(|e| BackendError::new(e.to_string()))?;
            if saved != database.as_str() {
                return Err(BackendError::new(
                    "the backup is of another database than the tenant record names",
                ));
            }
            self.hold(Some(lock));
            Ok(Some(note))
        })
    }

    #[cfg(feature = "laravel")]
    fn dropped<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let saved = self
                .saved
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let ((folders, limits), saved) = (self.files.as_ref()?, saved?);
            let lock = self.lock()?;
            let scoped = self.scoped(folders, *limits);
            Some(match scoped.remove_folder(id, &saved, lock).await {
                Ok(done) => done.to_owned(),
                Err(why) => format!("the tenant's folder stays: {why}"),
            })
        })
    }

    fn after_drop(&self, _: &TenantId) {
        self.hold(None);
    }
}

/// `--no-backup`: makes no backup, but holds the tenant's lock until the drop has returned, as
/// [`BackupTenantBeforeDrop`] does. Without it a restore could pass its last check, and put its
/// file in place after the drop: a database without a tenant. Refuses while a backup or restore of
/// the tenant runs.
pub struct LockTenantBeforeDrop<'a> {
    location: Option<&'a BackupLocation>,
    held: Mutex<Option<OperationLock>>,
}

impl<'a> LockTenantBeforeDrop<'a> {
    /// `location` is where the backups are. `None`: the application has no place for them, so no
    /// backup or restore can run and there is nothing to lock.
    pub fn new(location: Option<&'a BackupLocation>) -> Self {
        Self {
            location,
            held: Mutex::default(),
        }
    }

    fn hold(&self, lock: Option<OperationLock>) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = lock;
    }
}

impl BeforeDrop for LockTenantBeforeDrop<'_> {
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async move {
            if let Some(location) = self.location {
                let lock = location
                    .dir_for(id)
                    .and_then(|dir| OperationLock::acquire(&dir, id))
                    .map_err(|e| BackendError::new(e.to_string()))?;
                self.hold(Some(lock));
            }
            Ok(Some("no backup was made".to_owned()))
        })
    }

    fn after_drop(&self, _: &TenantId) {
        self.hold(None);
    }
}
