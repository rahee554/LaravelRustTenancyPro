//! The live-tenant guard of `tenant:restore`: which tenant may be overwritten, and the safety copy
//! taken first.
//!
//! - `--confirm=<id>` must repeat the tenant id exactly. It is checked before any file or database
//!   access ([`check_request`]), as for `tenant:drop`.
//! - The tenant record comes from the application's [`TenantAdmin`]. An unknown tenant, a target
//!   that is the central database, and a record whose database differs from the connection the
//!   restore would open are refused ([`check_target`]); a backend error fails closed.
//! - An active tenant (one that serves requests) is refused unless `--live` is given. Suspend it
//!   first and wait for `TENANCY_PRO_CACHE_TTL`, so running servers stop serving it from cache.
//! - A pre-restore backup ([`take_backup`]) runs by default after the dump was scanned and
//!   accepted, so a refused dump costs no backup. Any backup error stops the restore before the
//!   client runs. `--live` without the backup is refused.
//! - The record is read again after the backup: a tenant that became active meanwhile is refused
//!   unless `--live` was given.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::backend::TenancyBackend;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::{
    BackupError, BackupSettings, ProcessRunner, TenantConnections, backup_tenant,
};
use crate::tenant::{TenantDatabase, TenantId, TenantStatus};

/// The safety copy `tenant:restore` writes before it loads a dump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreRestoreBackup {
    /// Dump routines, triggers and events (`TENANCY_PRO_BACKUP_ROUTINES`, as `tenant:backup`).
    /// Independent of the restore's own `--allow-routines`.
    pub routines: bool,
    /// The time in the backup's file name, `<id>-<unix seconds>.sql`.
    pub unix_secs: u64,
}

impl PreRestoreBackup {
    /// A backup named with the current time.
    pub fn now(routines: bool) -> Self {
        let unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            routines,
            unix_secs,
        }
    }
}

/// What `tenant:restore` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreRequest<'a> {
    /// The tenant id.
    pub id: &'a str,
    /// The dump file name inside the backup directory.
    pub file: &'a str,
    /// `--confirm`: must equal `id` exactly.
    pub confirm: Option<&'a str>,
    /// `--force`: skip only the `-- Database:` header comparison.
    pub force: bool,
    /// `--live`: allow restoring an active tenant. Needs [`backup`](Self::backup).
    pub live: bool,
    /// The pre-restore backup; `None` is `--no-backup`.
    pub backup: Option<PreRestoreBackup>,
}

impl<'a> RestoreRequest<'a> {
    /// Unconfirmed, not forced, not live, with a pre-restore backup (no routines) named now.
    pub fn new(id: &'a str, file: &'a str) -> Self {
        Self {
            id,
            file,
            confirm: None,
            force: false,
            live: false,
            backup: Some(PreRestoreBackup::now(false)),
        }
    }

    /// Sets `--confirm`.
    pub fn confirmed(mut self, confirm: &'a str) -> Self {
        self.confirm = Some(confirm);
        self
    }

    /// Sets `--force`.
    pub fn forced(mut self, force: bool) -> Self {
        self.force = force;
        self
    }

    /// Sets `--live`.
    pub fn live(mut self, live: bool) -> Self {
        self.live = live;
        self
    }

    /// Sets the pre-restore backup; `None` is `--no-backup`.
    pub fn backup(mut self, backup: Option<PreRestoreBackup>) -> Self {
        self.backup = backup;
        self
    }
}

/// Pure: the id, the confirmation and the flag combination. Runs before any file or database
/// access.
pub(crate) fn check_request(request: &RestoreRequest<'_>) -> Result<TenantId, BackupError> {
    let id = TenantId::new(request.id).map_err(|_| BackupError::InvalidTenantId)?;
    if request.confirm != Some(id.as_str()) {
        return Err(BackupError::ConfirmationRequired(id.as_str().to_owned()));
    }
    if request.live && request.backup.is_none() {
        return Err(BackupError::LiveNeedsBackup);
    }
    Ok(id)
}

/// Reads the tenant record and refuses a target the restore must not overwrite.
pub(crate) async fn check_target(
    admin: &dyn TenantAdmin,
    tenant: &TenantId,
    db: &TenantDatabase,
    live: bool,
) -> Result<TenantStatus, BackupError> {
    let summary = admin
        .find(tenant)
        .await?
        .ok_or_else(|| BackupError::UnknownTenant(tenant.as_str().to_owned()))?;
    let central = admin.central_database();
    for name in [summary.database.as_str(), db.name.as_str()] {
        if name.eq_ignore_ascii_case(central) {
            return Err(BackupError::CentralDatabase(name.to_owned()));
        }
    }
    if summary.database != db.name {
        return Err(BackupError::TargetMismatch {
            record: summary.database.as_str().to_owned(),
            connection: db.name.as_str().to_owned(),
        });
    }
    if summary.status.is_servable() && !live {
        return Err(BackupError::TenantActive(tenant.as_str().to_owned()));
    }
    Ok(summary.status)
}

/// Writes the pre-restore backup with [`backup_tenant`], never overwriting a file. Any failure
/// becomes [`BackupError::PreRestoreBackupFailed`]; `backup_tenant` leaves no partial file.
pub(super) async fn take_backup(
    backend: &dyn TenancyBackend,
    connections: &dyn TenantConnections,
    runner: &dyn ProcessRunner,
    settings: &BackupSettings,
    tenant: &TenantId,
    backup: PreRestoreBackup,
) -> Result<PathBuf, BackupError> {
    let mut settings = settings.clone();
    settings.routines = backup.routines;
    backup_tenant(
        backend,
        connections,
        runner,
        &settings,
        tenant.as_str(),
        backup.unix_secs,
    )
    .await
    .map(|report| report.file)
    .map_err(|err| BackupError::PreRestoreBackupFailed(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_confirmation_must_repeat_the_id_exactly() {
        let base = RestoreRequest::new("acme", "acme.sql");
        for confirm in [None, Some("ACME"), Some("acme "), Some("other"), Some("")] {
            let mut req = base.clone();
            req.confirm = confirm;
            assert!(
                matches!(check_request(&req), Err(BackupError::ConfirmationRequired(id)) if id == "acme"),
                "{confirm:?}"
            );
        }
        assert_eq!(
            check_request(&base.clone().confirmed("acme"))
                .unwrap()
                .as_str(),
            "acme"
        );
    }

    #[test]
    fn an_invalid_id_and_live_without_a_backup_are_refused() {
        let bad = RestoreRequest::new("Bad.Id", "x.sql").confirmed("Bad.Id");
        assert!(matches!(
            check_request(&bad),
            Err(BackupError::InvalidTenantId)
        ));
        let live = RestoreRequest::new("acme", "acme.sql")
            .confirmed("acme")
            .live(true);
        assert!(check_request(&live).is_ok(), "live with the default backup");
        assert!(matches!(
            check_request(&live.backup(None)),
            Err(BackupError::LiveNeedsBackup)
        ));
    }
}
