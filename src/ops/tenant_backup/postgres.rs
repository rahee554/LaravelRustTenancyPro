//! PostgreSQL: `pg_dump` writes the backup and `pg_restore` loads it, both as the tenant's own login.
//!
//! No scan of the archive decides whether a restore is safe; the server does, because the login that
//! runs the archive's SQL can reach nothing but the tenant's own database. See `restore`.
//!
//! The whole of a backup or restore holds a lock in the tenant's database
//! ([`PgLock`](crate::postgres::backup::PgLock)), so it also keeps another server out, which the lock
//! file cannot. When its connection is lost another run can start and the tenant can be used. A
//! backup asks for the lock once more before it is published, and is thrown away without it. Every
//! step of a restore that changes a schema asks inside its own transaction, last, so without the lock
//! it changes nothing; the earlier data then stays aside for `--put-back`.

use std::time::{SystemTime, UNIX_EPOCH};

use super::{Job, TenantBackups};
use crate::ops::backup::files::Draft;
use crate::ops::backup::offload::{Cancel, offload};
use crate::ops::backup::{BackupError, BackupReport, ProcessRunner as _, ToolCommand, ToolIo};
use crate::postgres::PgBackup;
use crate::postgres::backup::{KEPT_SCHEMA, PassFile, PgLock, PgLogin};
use crate::tenant::TenantDatabase;

mod archive;
mod login;
mod put_back;
mod restore;
mod swapping;
use swapping::check_restorable;

const ENGINE: &str = "postgres";

fn refused(why: impl Into<String>) -> BackupError {
    BackupError::Refused(why.into())
}

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(e.kind().to_string())
}

/// Names one run, so that its sessions and its kept schema can be told from those of others.
fn run_id() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // Random per process: two servers can have the same process id at the same time.
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(nanos);
    format!("{}-{:016x}", std::process::id(), hasher.finish())
}

/// The connection reached the tenant's database, not one a pooler put in its place.
fn check_database(login: &PgLogin, db: &TenantDatabase) -> Result<(), BackupError> {
    if login.database == db.name.as_str() {
        return Ok(());
    }
    Err(refused(
        "the server opened another database than the tenant's; nothing was done",
    ))
}

/// What a backup is made for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Keep,
    /// The tenant is dropped afterwards, so a restore must be able to bring all of it back.
    BeforeDrop,
    /// The data in place is about to be replaced by the data a cut-off restore moved aside.
    PutBack,
}

impl TenantBackups<'_> {
    async fn lock_database(
        &self,
        pg: &PgBackup,
        job: Job<'_>,
    ) -> Result<Box<dyn PgLock>, BackupError> {
        let taken = pg.server().lock(&pg.acting_target(job.db)).await?;
        taken.ok_or_else(|| BackupError::Busy(job.tenant.as_str().to_owned()))
    }

    /// Runs `pg_dump` or `pg_restore` with a private password file.
    async fn run_pg(
        &self,
        db: &TenantDatabase,
        io: ToolIo,
        command: impl FnOnce(&PassFile) -> Result<ToolCommand, BackupError>,
    ) -> Result<(), BackupError> {
        let login = db.clone();
        // Making the file private runs two system tools on Windows.
        let pass = offload(Some(self.stop.clone()), self.settings.timeout, move |_| {
            PassFile::create(&login)
        })
        .await?;
        let command = command(&pass)?;
        let out = self.stoppable().run(&command, io).await?;
        if out.success {
            return Ok(());
        }
        let password = db.password.expose();
        Err(BackupError::ToolFailed {
            program: command.program,
            status: out.status,
            stderr: if password.is_empty() {
                out.stderr
            } else {
                out.stderr.replace(password, "[redacted]")
            },
        })
    }

    pub(super) async fn save_postgres(
        &self,
        pg: &PgBackup,
        job: Job<'_>,
        unix_secs: u64,
        purpose: Purpose,
    ) -> Result<BackupReport, BackupError> {
        let mut lock = self.lock_database(pg, job).await?;
        let saved = self.dump(pg, job, unix_secs, purpose, &mut *lock).await;
        lock.release().await;
        saved
    }

    /// Writes the backup. The caller holds `lock`.
    async fn dump(
        &self,
        pg: &PgBackup,
        job: Job<'_>,
        unix_secs: u64,
        purpose: Purpose,
        lock: &mut dyn PgLock,
    ) -> Result<BackupReport, BackupError> {
        let db = job.db;
        let at = pg.tenant_target(db);
        check_database(&pg.server().login(&at, pg.schema()).await?, db)?;
        let state = pg.server().state(&at, pg.schema()).await?;
        // A backup that silently leaves data out is worse than none.
        if state.interrupted && purpose != Purpose::PutBack {
            return Err(refused(format!(
                "a restore of this tenant was cut off: its earlier data is in the schema \
                 `{KEPT_SCHEMA}`. Put it back first: `tenant:restore {id} --put-back --confirm={id}`",
                id = job.tenant.as_str()
            )));
        }
        if state.elsewhere > 0 || state.large_objects > 0 {
            return Err(refused(format!(
                "the tenant's database holds {} objects (tables, functions, types or others) \
                 outside the schema `{}` and {} large objects, which this backup would leave out; \
                 nothing was written",
                state.elsewhere,
                pg.schema(),
                state.large_objects
            )));
        }
        let not_restorable = check_restorable(&state, pg, db);
        if purpose == Purpose::BeforeDrop
            && let Err(why) = &not_restorable
        {
            return Err(refused(format!(
                "tenant:restore could not put a backup of this tenant back, so it is kept: {why}. \
                 Save it by hand with pg_dump, then purge it with --no-backup"
            )));
        }
        let mut draft = Draft::begin(job.dir, job.tenant, unix_secs, "dump")?;
        let filled = self.fill(pg, db, &mut draft, state.relations).await;
        let checked = match filled {
            // Without the lock a restore may have emptied the schema while it was read.
            Ok(()) => lock.held().await,
            Err(err) => Err(err),
        };
        if let Err(err) = checked {
            return Err(draft.fail(err));
        }
        let (held, owner, database) = (job.lock.clone(), job.tenant.clone(), db.clone());
        let schema = pg.schema().to_owned();
        let publish = move |_: &Cancel| {
            let _held = held; // until this thread is done, also when nobody waits for it any more
            draft.publish(ENGINE, &owner, &database, Some(&schema))
        };
        let (file, mut warning) =
            offload(Some(self.stop.clone()), self.settings.timeout, publish).await?;
        let mut warn = |more: String| {
            warning = Some(match warning.take() {
                Some(before) => format!("{before}; {more}"),
                None => more,
            });
        };
        if let Err(why) = not_restorable {
            warn(format!("tenant:restore cannot put this backup back: {why}"));
        }
        if state.routines > 0 {
            warn(
                "the backup holds functions, triggers or rules; restoring it needs \
                 --allow-routines"
                    .to_owned(),
            );
        }
        Ok(BackupReport {
            tenant: job.tenant.as_str().to_owned(),
            database: db.name.as_str().to_owned(),
            file,
            warning,
        })
    }

    /// Runs `pg_dump` into the draft and checks what it wrote.
    async fn fill(
        &self,
        pg: &PgBackup,
        db: &TenantDatabase,
        draft: &mut Draft,
        relations: i64,
    ) -> Result<(), BackupError> {
        let io = ToolIo {
            stdin: None,
            stdout: Some(draft.file().try_clone().map_err(io_error)?),
        };
        let name = format!("tenancy-pro-{}", run_id());
        self.run_pg(db, io, |pass| {
            pg.dump_command(self.settings, db, pass, &name)
        })
        .await?;
        self.check_archive_written(pg, draft, relations).await
    }
}
