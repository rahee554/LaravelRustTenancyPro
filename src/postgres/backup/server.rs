//! What a backup or restore asks the PostgreSQL server itself, behind a small trait so the unit
//! tests need none. The implementation is [`FrameworkServer`](super::FrameworkServer).

use crate::backend::BoxFuture;
use crate::ops::backup::BackupError;
use crate::postgres::PostgresConnectionSettings;
use crate::tenant::TenantDatabase;

/// One database and the login used on it.
#[derive(Debug, Clone)]
pub(crate) struct PgTarget {
    pub(crate) db: TenantDatabase,
    pub(crate) settings: PostgresConnectionSettings,
}

/// What the login may do beyond the tenant's schema.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PgLogin {
    pub(crate) superuser: bool,
    /// It, or a role it is a member of, may create databases or roles, replicate, bypass row
    /// security, or is one of the server's predefined roles (`pg_monitor`, `pg_signal_backend`,
    /// `pg_read_server_files`, ...).
    pub(crate) powers: bool,
    /// Databases other than this one that it, or a role it is a member of, owns.
    pub(crate) other_databases: i64,
    /// Rights given to it, or to a role it is a member of, by name on other databases.
    pub(crate) other_grants: i64,
    /// Whether it owns this database itself.
    pub(crate) owns_database: bool,
    /// Whether it may create schemas in this database, or objects in another schema of it.
    pub(crate) creates: bool,
    pub(crate) database: String,
}

/// What is in the tenant's database. Nothing here counts what belongs to an extension.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PgState {
    /// [`KEPT_SCHEMA`](super::KEPT_SCHEMA) exists: a restore is running or was cut off.
    pub(crate) interrupted: bool,
    /// The run that made the kept schema (its comment). Empty without one.
    pub(crate) mark: String,
    /// Tables, views and sequences in the schema, without the mark (no backup holds it).
    pub(crate) relations: i64,
    /// Objects of any kind in the schema.
    pub(crate) objects: i64,
    /// Objects of any kind in other schemas.
    pub(crate) elsewhere: i64,
    pub(crate) large_objects: i64,
    /// Functions, triggers and rules in the schema.
    pub(crate) routines: i64,
    /// Those functions that run with their owner's rights.
    pub(crate) definers: i64,
    /// Range types in the schema. The server makes functions for them that belong to its superuser,
    /// so no other login can move one aside.
    pub(crate) ranges: i64,
}

/// Which open transaction holds the lock of a run. The server gives the number of a transaction once
/// only while it runs; the start of the session tells a restarted server. A pooler can hand the same
/// session to another run, so the session alone would not do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PgHolder {
    pub(crate) pid: i64,
    /// In microseconds.
    pub(crate) started: i64,
    pub(crate) transaction: String,
}

/// The lock of one backup or restore on the tenant's database. It is held by an open transaction,
/// so it also holds behind a pooler that shares sessions, and the server frees it when the
/// connection ends, however it ends.
pub(crate) trait PgLock: Send {
    fn holder(&self) -> PgHolder;
    /// [`BackupError::LockLost`] when the connection, and the lock with it, is gone. It is never taken
    /// again silently. The answer can be out of date at once: what must not happen without the lock is
    /// a step of [`PgServer::run`].
    fn held(&mut self) -> BoxFuture<'_, Result<(), BackupError>>;
    fn release(self: Box<Self>) -> BoxFuture<'static, ()>;
}

pub(crate) trait PgServer: Send + Sync {
    fn login<'a>(
        &'a self,
        at: &'a PgTarget,
        schema: &'a str,
    ) -> BoxFuture<'a, Result<PgLogin, BackupError>>;
    fn state<'a>(
        &'a self,
        at: &'a PgTarget,
        schema: &'a str,
    ) -> BoxFuture<'a, Result<PgState, BackupError>>;
    /// The lock of a run, or `None` while another run has it, on this server or another.
    fn lock<'a>(
        &'a self,
        at: &'a PgTarget,
    ) -> BoxFuture<'a, Result<Option<Box<dyn PgLock>>, BackupError>>;
    /// Runs the statements in one transaction, after every other change of the schemas has ended.
    /// `Ok` also when only the server's answer to the commit was lost: the server is asked.
    ///
    /// [`BackupError::LockLost`], and nothing is changed, unless `holder` still has the lock of the run
    /// at the end of that transaction. The statements hold the locks of the tables they change by
    /// then, so nobody can have written to these since. `None` only for ending the run's own tools.
    fn run<'a>(
        &'a self,
        at: &'a PgTarget,
        holder: Option<&'a PgHolder>,
        statements: Vec<String>,
    ) -> BoxFuture<'a, Result<(), BackupError>>;
}
