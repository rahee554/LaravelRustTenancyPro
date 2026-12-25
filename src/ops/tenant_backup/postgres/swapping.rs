//! One restore on its way: the state of the tenant's schemas, and how to go back
//! (`crate::postgres::backup`, `swap`).

use std::path::PathBuf;

use super::super::Job;
use super::{refused, run_id};
use crate::ops::backup::BackupError;
use crate::postgres::PgBackup;
use crate::postgres::backup::{KEPT_SCHEMA, PgHolder, PgLock, PgState, PgTarget, Swap};
use crate::tenant::{TenantDatabase, TenantId};

/// Whether `tenant:restore` can put a backup of this tenant back over it. The reason if not.
pub(super) fn check_restorable(
    state: &PgState,
    pg: &PgBackup,
    db: &TenantDatabase,
) -> Result<(), &'static str> {
    if state.ranges > 0 {
        return Err(
            "the tenant has a range type of its own, which only a superuser can move aside",
        );
    }
    if state.definers > 0 && pg.acting_target(db).db.username != db.username {
        return Err(
            "the tenant has SECURITY DEFINER functions, which a restore with a separate owner login \
             does not accept",
        );
    }
    Ok(())
}

/// Whether everything the tenant has can be moved aside and back.
pub(super) fn check_movable(state: &PgState, pg: &PgBackup) -> Result<(), BackupError> {
    if state.elsewhere > 0 {
        return Err(refused(format!(
            "the tenant's database holds {} objects (tables, functions, types or others) outside \
             the schema `{}`, which a restore would leave as they are; restore refused",
            state.elsewhere,
            pg.schema()
        )));
    }
    if state.ranges > 0 {
        return Err(refused(
            "the tenant's schema holds a range type of its own, which only a superuser can move \
             aside; restore refused. Restore it by hand with pg_restore into a new database",
        ));
    }
    Ok(())
}

/// Who makes room for the archive, and how to undo it.
pub(super) struct Swapping<'a> {
    pub(super) pg: &'a PgBackup,
    pub(super) by: PgTarget,
    pub(super) swap: Swap,
    /// The lock of this run. No step changes anything once it is gone.
    holder: PgHolder,
    tenant: TenantId,
    pub(super) backup: Option<PathBuf>,
}

impl<'a> Swapping<'a> {
    /// The lock comes later ([`hold`](Self::hold)); without one every step is refused.
    pub(super) fn new(pg: &'a PgBackup, job: Job<'_>) -> Result<Self, BackupError> {
        let by = pg.acting_target(job.db);
        let has_owner = by.db.username != job.db.username;
        Ok(Self {
            pg,
            swap: Swap::new(pg.schema(), &job.db.username, has_owner, &run_id())?,
            by,
            holder: PgHolder::default(),
            tenant: job.tenant.clone(),
            backup: None,
        })
    }

    pub(super) async fn state(&self) -> Result<PgState, BackupError> {
        self.pg.server().state(&self.by, self.pg.schema()).await
    }

    pub(super) fn hold(&mut self, lock: &dyn PgLock) {
        self.holder = lock.holder();
    }

    /// One step, only while this run has the lock.
    pub(super) async fn run(&self, statements: Vec<String>) -> Result<(), BackupError> {
        let holder = Some(&self.holder);
        self.pg.server().run(&self.by, holder, statements).await
    }

    /// For this run's own restore: its backup is of the data it moved aside.
    fn kept_aside(&self, cause: BackupError, undo: &BackupError) -> BackupError {
        BackupError::KeptAside {
            cause: Box::new(cause),
            undo: undo.to_string(),
            schema: KEPT_SCHEMA,
            pre_restore_backup: self.backup.clone(),
        }
    }

    /// Moves the data of an earlier restore that was cut off back, with `statements`.
    ///
    /// The kept schema is then the only copy of that data. The backup `--put-back` has just made is of
    /// what is in its place, so an error must never offer it as the earlier data.
    pub(super) async fn move_back(&self, statements: Vec<String>) -> Result<(), BackupError> {
        // No other run is alive while this one has the lock, but a tool of one can be.
        let moved = match self.run(self.swap.end_sessions(true)).await {
            Ok(()) => self.run(statements).await,
            Err(err) => Err(err),
        };
        moved.map_err(|err| {
            let undo = match &self.backup {
                Some(file) => format!(
                    "{err}; {} is a backup of what the schema `{}` holds now, not of the earlier \
                     data",
                    file.display(),
                    self.pg.schema()
                ),
                None => err.to_string(),
            };
            BackupError::KeptAside {
                cause: Box::new(refused("an earlier restore of this tenant was cut off")),
                undo,
                schema: KEPT_SCHEMA,
                pre_restore_backup: None,
            }
        })
    }

    /// Puts the data of a restore that was cut off back when nothing else is in its place. Returns
    /// what the schema holds now.
    ///
    /// Data in both schemas is the owner's decision: the tenant can have been in use since.
    pub(super) async fn clear_leftover(&self) -> Result<PgState, BackupError> {
        let state = self.state().await?;
        if !state.interrupted {
            return Ok(state);
        }
        if state.objects > 0 {
            let (schema, id) = (self.pg.schema(), self.tenant.as_str());
            return Err(refused(format!(
                "an earlier restore of this tenant was cut off. Its data from before that restore is \
                 in the schema `{KEPT_SCHEMA}`, and the schema `{schema}` holds data too: the backup \
                 that restore had loaded, and everything written since. Nothing was changed. Look at \
                 both and choose. To go back to `{KEPT_SCHEMA}`: `tenant:restore {id} --put-back \
                 --confirm={id}`, which backs `{schema}` up first. To keep `{schema}`: save the other \
                 schema with `pg_dump --schema={KEPT_SCHEMA}`, then drop it as the login that owns \
                 the tables, with `DROP SCHEMA {KEPT_SCHEMA} CASCADE`"
            )));
        }
        self.move_back(self.swap.put_back()).await?;
        self.state().await
    }

    /// Ends a restore that failed after the first change was tried. Not stopped by a signal: until
    /// it is done the tenant has no data.
    ///
    /// `moved`: the first step was done, so the earlier data must be in the kept schema, and
    /// `pg_restore` may have run. Without the lock the undo is refused like every step: the tenant can
    /// have been used since, and the undo would drop what it wrote.
    pub(super) async fn give_up(
        &self,
        cause: BackupError,
        moved: bool,
        lock: &mut dyn PgLock,
    ) -> BackupError {
        if moved {
            // Also without the lock: a killed `pg_restore` can go on, on the server, for a while.
            let own = self.swap.end_sessions(false);
            if let Err(err) = self.pg.server().run(&self.by, None, own).await {
                return self.kept_aside(cause, &err);
            }
        }
        let state = match self.state().await {
            Ok(state) => state,
            Err(err) => return self.kept_aside(cause, &err),
        };
        let pre_restore_backup = self.backup.clone();
        if state.interrupted && state.mark == self.swap.name() {
            return match self.run(self.swap.undo()).await {
                Ok(()) => BackupError::NotRestored {
                    cause: Box::new(cause),
                    pre_restore_backup,
                },
                Err(err) => self.kept_aside(cause, &err),
            };
        }
        if moved {
            return BackupError::EarlierDataGone {
                cause: Box::new(cause),
                pre_restore_backup,
            };
        }
        if state.interrupted {
            // Another run came first, after this one lost its lock.
            return BackupError::Busy(self.tenant.as_str().to_owned());
        }
        // This run changed nothing. Only with the lock is it sure that no other did.
        match lock.held().await {
            Ok(()) => BackupError::NotRestored {
                cause: Box::new(cause),
                pre_restore_backup,
            },
            Err(_) if matches!(cause, BackupError::LockLost) => cause,
            Err(lost) => refused(format!("{cause}; {lost}")),
        }
    }
}
