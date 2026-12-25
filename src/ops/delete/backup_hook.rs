//! The backup-before-drop hook: reuses [`backup_tenant`] unchanged.

use super::BeforeDrop;
use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::ops::backup::{BackupSettings, ProcessRunner, TenantConnections, backup_tenant};
use crate::tenant::{DatabaseName, TenantId};

/// Dumps the tenant's database before it is dropped. A failed dump stops the drop.
pub struct BackupBeforeDrop<'a> {
    /// Tenant list, used by the backup to confirm the tenant exists.
    pub backend: &'a dyn TenancyBackend,
    /// Where each tenant's database is.
    pub connections: &'a dyn TenantConnections,
    /// Runs the dump tool.
    pub runner: &'a dyn ProcessRunner,
    /// Backup directory and tool names.
    pub settings: &'a BackupSettings,
    /// The time used in the backup file name.
    pub unix_secs: u64,
}

impl BeforeDrop for BackupBeforeDrop<'_> {
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async move {
            let report = backup_tenant(
                self.backend,
                self.connections,
                self.runner,
                self.settings,
                id.as_str(),
                self.unix_secs,
            )
            .await
            .map_err(|e| BackendError::new(e.to_string()))?;
            if !report.database.eq_ignore_ascii_case(database.as_str()) {
                return Err(BackendError::new(
                    "the backup is of another database than the tenant record names",
                ));
            }
            Ok(Some(format!("backup {}", report.file.display())))
        })
    }
}

/// Does nothing. The commands use
/// [`LockTenantBeforeDrop`](crate::ops::tenant_backup::LockTenantBeforeDrop) for `--no-backup`,
/// which keeps a restore out while the tenant is dropped; this one does not.
pub struct NoBackup;

impl BeforeDrop for NoBackup {
    fn before_drop<'a>(
        &'a self,
        _id: &'a TenantId,
        _database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async { Ok(Some("no backup taken".to_owned())) })
    }
}
