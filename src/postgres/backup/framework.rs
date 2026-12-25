//! [`PgServer`] over the framework's own connections. Every call opens one and closes it again.

use laravel::db::{self, AssertSqlSafe, Connection, Row, Transaction};

use super::KEPT_SCHEMA;
use super::server::{PgHolder, PgLock, PgLogin, PgServer, PgState, PgTarget};
use super::sql::{
    COMMITTED, HOLDER, LOCK_LIMIT, LOGIN, NO_IDLE_LIMIT, RUN_LOCK, SEARCH_PATH, STATE, STEP_LOCK,
    STILL_HELD, STILL_THERE, THIS_TRANSACTION,
};
use crate::backend::BoxFuture;
use crate::ops::backup::BackupError;
use crate::tenant::{Tenant, TenantId, TenantStatus};

pub(crate) struct FrameworkServer;

fn failed(what: &str, at: &PgTarget, error: &dyn std::fmt::Display) -> BackupError {
    let mut text = error.to_string();
    let password = at.db.password.expose();
    if !password.is_empty() {
        text = text.replace(password, "[redacted]");
    }
    BackupError::Refused(format!("{what}: {text}"))
}

fn open(at: &PgTarget) -> Result<Connection, BackupError> {
    super::endpoint(&at.db)?;
    // The id and the status are not part of a connection.
    let tenant = Tenant {
        id: TenantId::new("backup").map_err(|_| BackupError::InvalidTenantId)?,
        status: TenantStatus::Active,
        database: at.db.clone(),
    };
    let config = at
        .settings
        .connection_config(&tenant, 1)
        .map_err(|e| BackupError::Refused(e.to_string()))?;
    db::manager()
        .connect(config)
        .map_err(|e| failed("opening the tenant's database failed", at, &e))
}

/// The one row `sql` returns, with `binds` as its text parameters.
async fn row(
    at: &PgTarget,
    what: &str,
    sql: &'static str,
    binds: &[&str],
) -> Result<Row, BackupError> {
    let conn = open(at)?;
    let found = conn
        .transaction(async |tx| {
            tx.query(SEARCH_PATH).unprepared().await?;
            let mut query = tx.query(sql);
            for bind in binds {
                query = query.bind((*bind).to_owned());
            }
            query.select_one().await
        })
        .await;
    conn.close().await;
    let found = found.map_err(|e| failed(what, at, &e))?;
    found.ok_or_else(|| BackupError::Refused(format!("{what}: the server gave no answer")))
}

/// Waits for a change of the schemas that is still going on, also one of a run whose answer or lock
/// was lost, and keeps others out until the transaction ends.
async fn begin_step(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for sql in [SEARCH_PATH, LOCK_LIMIT, STEP_LOCK] {
        tx.query(sql).unprepared().await?;
    }
    Ok(())
}

/// Fails the transaction, and sets `lost`, when `holder` no longer has the lock of its run.
async fn check_held(
    tx: &mut Transaction<'_>,
    holder: Option<&PgHolder>,
    lost: &mut bool,
) -> laravel::Result<()> {
    let Some(holder) = holder else {
        return Ok(());
    };
    let row = tx
        .query(STILL_HELD)
        .bind(holder.pid.to_string())
        .bind(holder.started.to_string())
        .bind(holder.transaction.clone())
        .select_one()
        .await?;
    let held = match row {
        Some(row) => row.try_get::<i64>("held")? != 0,
        None => false,
    };
    if held {
        return Ok(());
    }
    *lost = true;
    Err(laravel::Error::msg(BackupError::LockLost.to_string()))
}

/// Whether the transaction `id` took effect. Asked after an error, which can be a lost answer.
async fn committed(at: &PgTarget, id: i64) -> Result<bool, BackupError> {
    let conn = open(at)?;
    let asked = conn
        .transaction(async |tx| {
            begin_step(tx).await?; // afterwards it has ended, one way or the other
            let row = tx
                .query(COMMITTED)
                .bind(id.to_string())
                .select_one()
                .await?;
            Ok(match row {
                Some(row) => row.try_get::<i64>("committed")? != 0,
                None => false,
            })
        })
        .await;
    conn.close().await;
    asked.map_err(|e| failed("asking the server for the outcome failed", at, &e))
}

/// The lock of a run: this transaction holds it, and nothing else happens in it.
struct Held {
    tx: Transaction<'static>,
    conn: Connection,
    holder: PgHolder,
}

impl PgLock for Held {
    fn holder(&self) -> PgHolder {
        self.holder.clone()
    }

    fn held(&mut self) -> BoxFuture<'_, Result<(), BackupError>> {
        Box::pin(async move {
            // Inside a transaction the framework never repeats a query on a new connection.
            let answer = self.tx.query(STILL_THERE).select_one().await;
            answer.map(drop).map_err(|_| BackupError::LockLost)
        })
    }

    fn release(self: Box<Self>) -> BoxFuture<'static, ()> {
        let Self { tx, conn, .. } = *self;
        Box::pin(async move {
            let _ = tx.rollback().await;
            conn.close().await;
        })
    }
}

impl PgServer for FrameworkServer {
    fn login<'a>(
        &'a self,
        at: &'a PgTarget,
        schema: &'a str,
    ) -> BoxFuture<'a, Result<PgLogin, BackupError>> {
        Box::pin(async move {
            let what = "reading the login's rights failed";
            let row = row(at, what, LOGIN, &[schema, KEPT_SCHEMA]).await?;
            let bad = |e: laravel::Error| failed(what, at, &e);
            let number = |name: &'static str| row.try_get::<i64>(name).map_err(bad);
            Ok(PgLogin {
                superuser: number("superuser")? != 0,
                powers: number("powers")? != 0,
                other_databases: number("other_databases")?,
                other_grants: number("other_grants")?,
                owns_database: number("owns_database")? != 0,
                creates: number("creates")? != 0,
                database: row.try_get::<String>("database").map_err(bad)?,
            })
        })
    }

    fn state<'a>(
        &'a self,
        at: &'a PgTarget,
        schema: &'a str,
    ) -> BoxFuture<'a, Result<PgState, BackupError>> {
        Box::pin(async move {
            let what = "reading the tenant's schema failed";
            let row = row(at, what, STATE, &[schema, KEPT_SCHEMA]).await?;
            let bad = |e: laravel::Error| failed(what, at, &e);
            let number = |name: &'static str| row.try_get::<i64>(name).map_err(bad);
            Ok(PgState {
                interrupted: number("interrupted")? != 0,
                mark: row.try_get::<String>("mark").map_err(bad)?,
                relations: number("relations")?,
                objects: number("objects")?,
                elsewhere: number("elsewhere")?,
                large_objects: number("large_objects")?,
                routines: number("routines")?,
                definers: number("definers")?,
                ranges: number("ranges")?,
            })
        })
    }

    fn lock<'a>(
        &'a self,
        at: &'a PgTarget,
    ) -> BoxFuture<'a, Result<Option<Box<dyn PgLock>>, BackupError>> {
        Box::pin(async move {
            let conn = open(at)?;
            let taken = async {
                let mut tx = conn.begin().await?;
                for sql in [SEARCH_PATH, NO_IDLE_LIMIT] {
                    tx.query(sql).unprepared().await?;
                }
                let row = tx.query(RUN_LOCK).select_one().await?;
                let ours = match row {
                    Some(row) => row.try_get::<i64>("taken")? != 0,
                    None => false,
                };
                if !ours {
                    return Ok(None);
                }
                let row = tx.query(HOLDER).select_one().await?;
                let row = row.ok_or_else(|| laravel::Error::msg("the lock is not listed"))?;
                let holder = PgHolder {
                    pid: row.try_get("pid")?,
                    started: row.try_get("started")?,
                    transaction: row.try_get("transaction")?,
                };
                Ok::<_, laravel::Error>(Some((tx, holder)))
            }
            .await;
            match taken {
                Ok(Some((tx, holder))) => {
                    Ok(Some(Box::new(Held { tx, conn, holder }) as Box<dyn PgLock>))
                }
                Ok(None) => {
                    conn.close().await;
                    Ok(None)
                }
                Err(e) => {
                    conn.close().await;
                    Err(failed("taking the tenant's backup lock failed", at, &e))
                }
            }
        })
    }

    fn run<'a>(
        &'a self,
        at: &'a PgTarget,
        holder: Option<&'a PgHolder>,
        statements: Vec<String>,
    ) -> BoxFuture<'a, Result<(), BackupError>> {
        Box::pin(async move {
            let conn = open(at)?;
            let (mut id, mut lost) = (None, false);
            let (seen, gone) = (&mut id, &mut lost);
            let done = conn
                .transaction(async |tx| {
                    begin_step(tx).await?;
                    if let Some(row) = tx.query(THIS_TRANSACTION).select_one().await? {
                        *seen = Some(row.try_get::<i64>("id")?);
                    }
                    // This one only saves work. The one below decides.
                    check_held(tx, holder, gone).await?;
                    for sql in statements {
                        // Built from validated names only (`swap`).
                        tx.query(AssertSqlSafe(sql)).unprepared().await?;
                    }
                    check_held(tx, holder, gone).await
                })
                .await;
            conn.close().await;
            let Err(error) = done else { return Ok(()) };
            if lost {
                return Err(BackupError::LockLost); // rolled back before it was committed
            }
            let what = "changing the tenant's schema failed";
            // Without the id nothing had been sent yet.
            match id {
                Some(id) => match committed(at, id).await {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(failed(what, at, &error)),
                    Err(unknown) => {
                        let error = format!("{error}; and {unknown}");
                        Err(failed(what, at, &error))
                    }
                },
                None => Err(failed(what, at, &error)),
            }
        })
    }
}
