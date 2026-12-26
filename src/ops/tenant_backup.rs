//! Backup and restore of one tenant, whatever engine its database is on.
//!
//! [`TenantBackups`] is what `tenant:backup`, `tenant:restore` and the backup before a scheduled
//! drop use. The tenant's [`BackupEngine`] decides how, never the backup file: a file of another engine
//! is refused.
//!
//! | Engine | Backup | File | Restore |
//! |---|---|---|---|
//! | MySQL, MariaDB | `mysqldump` ([`backup_tenant`]) | `.sql` | `mysql` after a scan ([`restore_tenant`]); can stop half way |
//! | SQLite (feature `sqlite`) | SQLite's online backup | `.sqlite` | the same, over the live file; all or nothing |
//! | PostgreSQL (feature `postgres`) | `pg_dump` | `.dump` | `pg_restore` as the tenant's own login; all or nothing |
//!
//! A PostgreSQL restore that is cut off (a crash, not an error) leaves the earlier data in another
//! schema; [`TenantBackups::put_back`] goes back to it.
//!
//! The guards are the same for every engine: `--confirm=<id>`, a known tenant whose record names the
//! database that is written, never the central one, no active tenant without `--live`, a backup of
//! the current data first unless `--no-backup`, the status read again after it, and one operation
//! per tenant at a time.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::admin::TenantAdmin;
use super::backup::{
    BackupError, BackupLocation, BackupReport, BackupSettings, OperationLock, ProcessRunner,
    StopFlag, StoppableRunner, TenantConnections, backup_tenant, tenant_database,
};
use super::restore::{RestoreReport, RestoreRequest, guard, restore_tenant_with};
use crate::backend::{BoxFuture, TenancyBackend};
use crate::tenant::{TenantDatabase, TenantId};

mod before_drop;
mod engine;
mod mark;
use mark::Use;
#[cfg(feature = "postgres")]
mod postgres;
mod report;
#[cfg(feature = "laravel")]
pub mod scoped;
#[cfg(feature = "sqlite")]
mod sqlite;
pub use before_drop::{BackupTenantBeforeDrop, LockTenantBeforeDrop};
pub use engine::{BackupEngine, ChooseEngine};
pub use report::{PutBackReport, restore_lines};

/// One tenant, the directory of its backups, and the lock that keeps other operations on it out.
#[derive(Clone, Copy)]
#[cfg_attr(not(any(feature = "sqlite", feature = "postgres")), allow(dead_code))]
struct Job<'a> {
    tenant: &'a TenantId,
    db: &'a TenantDatabase,
    dir: &'a Path,
    /// Cloned into every thread that writes, so the lock is free only when the last one is done.
    lock: &'a Arc<OperationLock>,
    /// Asked once by a restore, when everything is checked and backed up and nothing is changed yet.
    before_load: Option<&'a dyn BeforeLoad>,
}

/// The last step before a restore changes the database. An error stops it there.
pub(crate) trait BeforeLoad: Send + Sync {
    fn before_load(&self) -> BoxFuture<'_, Result<(), BackupError>>;
}

impl Job<'_> {
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    async fn before_load(&self) -> Result<(), BackupError> {
        match self.before_load {
            Some(hook) => hook.before_load().await,
            None => Ok(()),
        }
    }
}

/// Everything a backup or restore of a tenant needs.
#[derive(Clone)]
pub struct TenantBackups<'a> {
    /// The tenant list.
    pub backend: &'a dyn TenancyBackend,
    /// Where each tenant's database is.
    pub connections: &'a dyn TenantConnections,
    /// Runs the external tools (not used for SQLite).
    pub runner: &'a dyn ProcessRunner,
    /// Says which engine a tenant's database is on: a [`BackupEngine`] when all are on one.
    pub engine: &'a dyn ChooseEngine,
    /// Where the backups are.
    pub location: &'a BackupLocation,
    /// The MySQL tools, the routines setting and the time limit. Its `dir` is not used:
    /// [`location`](Self::location) decides.
    pub settings: &'a BackupSettings,
    /// Ends the operation early once it is set.
    pub stop: StopFlag,
}

impl TenantBackups<'_> {
    /// `tenant:backup <id>`: writes a backup of the tenant's current data and returns its file.
    /// `unix_secs` is the time in the file name, `<id>-<unix_secs>.<extension>`; an existing file is
    /// never replaced.
    ///
    /// # Errors
    ///
    /// [`BackupError`]; no partial file is left.
    pub async fn backup(&self, id: &str, unix_secs: u64) -> Result<BackupReport, BackupError> {
        let made = self.backup_and_hold(id, unix_secs, false).await;
        made.map(|(report, _)| report)
    }

    /// [`backup`](Self::backup), and the tenant's lock, still held. `before_drop`: refuses a tenant
    /// whose backup [`restore`](Self::restore) could not put back.
    async fn backup_and_hold(
        &self,
        id: &str,
        unix_secs: u64,
        before_drop: bool,
    ) -> Result<(BackupReport, Arc<OperationLock>), BackupError> {
        let tenant = TenantId::new(id).map_err(|_| BackupError::InvalidTenantId)?;
        // The tenant must be known before a folder is made for it.
        let (tenant, db) = tenant_database(self.backend, self.connections, tenant.as_str()).await?;
        let engine = self.engine.engine_for(&db)?;
        let dir = self.location.dir_for(&tenant)?;
        let lock = Arc::new(OperationLock::acquire(&dir, &tenant)?);
        let job = Job {
            tenant: &tenant,
            db: &db,
            dir: &dir,
            lock: &lock,
            before_load: None,
        };
        let report = self.save(&engine, job, unix_secs, before_drop).await?;
        Ok((report, lock))
    }

    /// A backup for a caller that holds the tenant's lock already (`tenant:migrate-fresh`).
    pub(crate) async fn save_held(
        &self,
        tenant: &TenantId,
        db: &TenantDatabase,
        dir: &Path,
        lock: &Arc<OperationLock>,
        unix_secs: u64,
    ) -> Result<BackupReport, BackupError> {
        let engine = self.engine.engine_for(db)?;
        let job = Job {
            tenant,
            db,
            dir,
            lock,
            before_load: None,
        };
        self.save(&engine, job, unix_secs, false).await
    }

    async fn save(
        &self,
        engine: &BackupEngine,
        job: Job<'_>,
        unix_secs: u64,
        before_drop: bool,
    ) -> Result<BackupReport, BackupError> {
        self.refuse_other_database(engine, job, Use::Save).await?;
        match engine {
            BackupEngine::MySql => {
                let runner = self.stoppable();
                let settings = self.mysql_settings(job.dir);
                let id = job.tenant.as_str();
                let (backend, connections) = (self.backend, self.connections);
                let mut report =
                    backup_tenant(backend, connections, &runner, &settings, id, unix_secs).await?;
                if before_drop && !settings.routines {
                    let left_out = "stored routines, triggers and events, if the tenant had any, \
                                    are not in it (TENANCY_PRO_BACKUP_ROUTINES is off)";
                    report.warning = Some(match report.warning.take() {
                        Some(before) => format!("{before}; {left_out}"),
                        None => left_out.to_owned(),
                    });
                }
                Ok(report)
            }
            #[cfg(feature = "sqlite")]
            BackupEngine::Sqlite(files) => self.save_sqlite(files, job, unix_secs).await,
            #[cfg(feature = "postgres")]
            BackupEngine::Postgres(pg) => {
                let purpose = if before_drop {
                    postgres::Purpose::BeforeDrop
                } else {
                    postgres::Purpose::Keep
                };
                self.save_postgres(pg, job, unix_secs, purpose).await
            }
        }
    }

    /// `tenant:restore <id> <file>`: puts the data of a backup in the place of the tenant's current
    /// data, after the guards (see the module docs). `settings.routines` accepts stored code in the
    /// backup (`--allow-routines`).
    ///
    /// # Errors
    ///
    /// [`BackupError`]. [`BackupError::NotRestored`]: the earlier data is still in place.
    /// [`BackupError::RestoreFailed`] (MySQL): it may be partly replaced.
    /// [`BackupError::KeptAside`] and [`BackupError::EarlierDataGone`] (PostgreSQL): see there.
    pub async fn restore(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
    ) -> Result<RestoreReport, BackupError> {
        // Confirmation and flags before any file or database access, the file type before any file.
        let tenant = guard::check_request(request)?;
        let (tenant, db) = tenant_database(self.backend, self.connections, tenant.as_str()).await?;
        #[cfg(feature = "laravel")]
        crate::moves::guard::refuse_while_moving(&tenant).await?;
        let engine = self.engine.engine_for(&db)?;
        engine.check_file(request.file)?;
        guard::check_target(admin, &tenant, &db, request.live).await?;
        let dir = self.location.dir_for(&tenant)?;
        let lock = Arc::new(OperationLock::acquire(&dir, &tenant)?);
        let job = Job {
            tenant: &tenant,
            db: &db,
            dir: &dir,
            lock: &lock,
            before_load: None,
        };
        let report = self.restore_held(&engine, admin, request, job).await?;
        self.mark_again(&tenant).await?;
        Ok(report)
    }

    /// The database part of a restore, for a caller that made its checks and holds the tenant's lock.
    /// The caller marks the database ([`mark_again`](Self::mark_again)) when everything is in place: an
    /// error from here means that files put in place with it must go back.
    async fn restore_held(
        &self,
        engine: &BackupEngine,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
    ) -> Result<RestoreReport, BackupError> {
        self.refuse_other_database(engine, job, Use::Replace)
            .await?;
        match engine {
            BackupEngine::MySql => {
                let runner = self.stoppable();
                let settings = self.mysql_settings(job.dir);
                let tenants = (self.backend, self.connections);
                let hook = job.before_load;
                restore_tenant_with(tenants, admin, &runner, &settings, request, hook).await
            }
            #[cfg(feature = "sqlite")]
            BackupEngine::Sqlite(files) => self.restore_sqlite(files, admin, request, job).await,
            #[cfg(feature = "postgres")]
            BackupEngine::Postgres(pg) => self.restore_postgres(pg, admin, request, job).await,
        }
    }

    /// `tenant:restore <id> --put-back`: after a PostgreSQL restore that was cut off, goes back to
    /// the data it had moved aside. What is in place now is backed up first. The guards are those of
    /// [`restore`](Self::restore); `file` and `force` of the request are not used.
    ///
    /// # Errors
    ///
    /// [`BackupError`]; also when no restore was cut off, and for the other engines, where that
    /// cannot leave data aside.
    pub async fn put_back(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
    ) -> Result<PutBackReport, BackupError> {
        let tenant = guard::check_request(request)?;
        let (tenant, db) = tenant_database(self.backend, self.connections, tenant.as_str()).await?;
        #[cfg(feature = "laravel")]
        crate::moves::guard::refuse_while_moving(&tenant).await?;
        let engine = self.engine.engine_for(&db)?;
        guard::check_target(admin, &tenant, &db, request.live).await?;
        #[cfg(feature = "postgres")]
        if let BackupEngine::Postgres(pg) = &engine {
            let dir = self.location.dir_for(&tenant)?;
            let lock = Arc::new(OperationLock::acquire(&dir, &tenant)?);
            let job = Job {
                tenant: &tenant,
                db: &db,
                dir: &dir,
                lock: &lock,
                before_load: None,
            };
            self.refuse_other_database(&engine, job, Use::Replace)
                .await?;
            let report = self.put_back_postgres(pg, admin, request, job).await?;
            self.mark_again(&tenant).await?;
            return Ok(report);
        }
        Err(BackupError::NothingToPutBack(format!(
            "a restore on {} never moves data aside; there is nothing to put back",
            engine.name()
        )))
    }

    fn stoppable(&self) -> StoppableRunner<'_> {
        StoppableRunner {
            inner: self.runner,
            stop: self.stop.clone(),
        }
    }

    fn mysql_settings(&self, dir: &Path) -> BackupSettings {
        BackupSettings {
            dir: PathBuf::from(dir),
            ..self.settings.clone()
        }
    }
}

#[cfg(test)]
mod tests;
