//! The order of the steps of a PostgreSQL restore. The earlier data is moved aside first and put
//! back when anything fails (`swapping`).

use super::super::{Job, TenantBackups};
use super::archive::check_opened;
use super::swapping::{Swapping, check_movable};
use super::{ENGINE, Purpose, io_error, refused};
use crate::identity::restoring::take_over;
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::files::Opened;
use crate::ops::backup::offload::{Cancel, offload};
use crate::ops::backup::{BackupError, ToolIo};
use crate::ops::restore::{RestoreReport, RestoreRequest, guard};
use crate::postgres::PgBackup;
use crate::postgres::backup::{PgLock, PgState};
use crate::tenant::TenantDatabase;

/// What the restored schema may not hold. `finish` looks again, in the transaction that hands the
/// objects over; this one says it before that.
fn check_restored(
    now: &PgState,
    before: &PgState,
    routines: bool,
    has_owner: bool,
    has_manifest: bool,
) -> Result<(), BackupError> {
    if now.elsewhere > 0 {
        return Err(refused(
            "the backup made objects outside the tenant's schema; they are not accepted",
        ));
    }
    if now.definers > 0 && has_owner {
        return Err(refused(
            "the backup holds SECURITY DEFINER functions, which would run with the rights of the \
             owner login; they are not accepted",
        ));
    }
    if now.routines > 0 && !routines {
        return Err(refused(
            "the backup holds functions, triggers or rules; they are accepted only with \
             --allow-routines",
        ));
    }
    if now.relations == 0 && before.relations > 0 && !has_manifest {
        return Err(refused("the backup holds no table of the tenant's schema"));
    }
    Ok(())
}

impl TenantBackups<'_> {
    pub(in crate::ops::tenant_backup) async fn restore_postgres(
        &self,
        pg: &PgBackup,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
    ) -> Result<RestoreReport, BackupError> {
        let opened = Opened::open(job.dir, request.file)?;
        opened.check_owner(ENGINE, job.tenant, job.db, request.force)?;
        if let Some(manifest) = &opened.manifest
            && manifest.schema.as_deref() != Some(pg.schema())
        {
            return Err(refused(format!(
                "the backup is of another schema than `{}`; restore refused",
                pg.schema()
            )));
        }
        let (stop, limit) = (Some(self.stop.clone()), self.settings.timeout);
        let mut opened = offload(stop, limit, move |cancel: &Cancel| {
            let mut opened = opened;
            check_opened(&mut opened, cancel).map(|()| opened)
        })
        .await?;
        self.check_logins(pg, job).await?;
        let mut swapping = Swapping::new(pg, job)?;
        let mut lock = self.lock_database(pg, job).await?;
        swapping.hold(&*lock);
        let done = self
            .replace(admin, request, job, &mut opened, &mut swapping, &mut *lock)
            .await;
        lock.release().await;
        done?;
        Ok(RestoreReport {
            tenant: job.tenant.as_str().to_owned(),
            database: job.db.name.as_str().to_owned(),
            file: opened.real,
            forced: request.force,
            routines: self.settings.routines,
            pre_restore_backup: swapping.backup,
            live: request.live,
        })
    }

    /// Everything that needs the lock.
    async fn replace(
        &self,
        admin: &dyn TenantAdmin,
        request: &RestoreRequest<'_>,
        job: Job<'_>,
        opened: &mut Opened,
        swapping: &mut Swapping<'_>,
        lock: &mut dyn PgLock,
    ) -> Result<(), BackupError> {
        let before = swapping.clear_leftover().await?;
        check_movable(&before, swapping.pg)?;
        // The backup is accepted; only now is the safety copy worth taking.
        if let Some(backup) = request.backup {
            let saved = self
                .dump(swapping.pg, job, backup.unix_secs, Purpose::Keep, lock)
                .await
                .map_err(|err| BackupError::PreRestoreBackupFailed(err.to_string()))?;
            swapping.backup = Some(saved.file);
        }
        // The status may have changed while the backup ran.
        guard::check_target(admin, job.tenant, job.db, request.live).await?;
        opened.check_unchanged()?;
        if self.stop.is_stopped() {
            return Err(BackupError::Cancelled);
        }
        // Built now: nothing may fail unnoticed once the data is moved.
        let mark = take_over(swapping.pg.schema(), job.tenant);
        let finish = swapping.swap.finish(self.settings.routines, mark)?;
        if let Err(cause) = job.before_load().await {
            return Err(BackupError::NotRestored {
                cause: Box::new(cause),
                pre_restore_backup: swapping.backup.clone(),
            });
        }
        if let Err(err) = swapping.run(swapping.swap.begin()).await {
            return Err(swapping.give_up(err, false, lock).await);
        }
        let loaded = match self.load(swapping, job.db, opened, &before, lock).await {
            // `finish` asks again, inside its transaction. This one saves it the work.
            Ok(()) => lock.held().await,
            Err(err) => Err(err),
        };
        if let Err(err) = loaded {
            return Err(swapping.give_up(err, true, lock).await);
        }
        match swapping.run(finish).await {
            Ok(()) => Ok(()),
            Err(err) => Err(swapping.give_up(err, true, lock).await),
        }
    }

    /// Loads the archive into the empty schema and checks what it brought.
    async fn load(
        &self,
        swapping: &Swapping<'_>,
        db: &TenantDatabase,
        opened: &mut Opened,
        before: &PgState,
        lock: &mut dyn PgLock,
    ) -> Result<(), BackupError> {
        // `pg_restore` cannot ask by itself. This leaves it only a moment to start without the lock.
        lock.held().await?;
        let io = ToolIo {
            stdin: Some(opened.file.try_clone().map_err(io_error)?),
            stdout: None,
        };
        self.run_pg(db, io, |pass| {
            let name = swapping.swap.name();
            swapping.pg.restore_command(self.settings, db, pass, name)
        })
        .await?;
        opened.check_unchanged()?;
        let now = swapping.state().await?;
        let has_owner = swapping.by.db.username != db.username;
        let (routines, manifest) = (self.settings.routines, opened.manifest.is_some());
        check_restored(&now, before, routines, has_owner, manifest)
    }
}
