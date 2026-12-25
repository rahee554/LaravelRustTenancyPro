//! Dropping a SQLite tenant: its file, then its rows, with the tenant's row held.

use laravel::db::{self, Values, col};

use super::rows::{central, failed};
use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::DueDrop;
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

const DELETIONS: &str = "tenant_deletions";

/// What the decision reads from the held row.
type Row = (String, Option<String>, Option<String>, Option<String>);

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

/// The checks on the held row (the callers' own are advisory).
fn guard(row: &Row, database: &DatabaseName) -> BackendResult<()> {
    let (status, stored, mode, engine) = row;
    // A status that cannot be read may be an active one.
    if !status
        .parse::<TenantStatus>()
        .is_ok_and(|status| !status.is_servable())
    {
        return Err(refused("refusing: the tenant is active"));
    }
    if mode.as_deref() != Some("dedicated") {
        return Err(refused(
            "refusing: only a dedicated-mode tenant can be dropped",
        ));
    }
    if engine.as_deref().is_some_and(|engine| engine != "sqlite") {
        return Err(refused("refusing: the tenant is not on SQLite"));
    }
    if stored.as_deref() != Some(database.as_str()) {
        return Err(refused("refusing: the tenant row names another database"));
    }
    Ok(())
}

/// Runs `remove`, then deletes the rows. With `due_at`, only while the scheduled deletion of `id`
/// is due at that time. When `remove` fails, the rows stay and the next run finishes.
pub(super) async fn drop_tenant(
    id: &TenantId,
    database: &DatabaseName,
    due_at: Option<u64>,
    remove: impl FnOnce() -> BackendResult<()>,
) -> BackendResult<DueDrop> {
    let conn = central()?;
    let mut kept = None;
    let done = conn
        .transaction(async |_| {
            let own = || conn.table("tenants").filter(col("id").eq(id.as_str()));
            // A write that changes nothing takes the lock on every engine (`rows::holding`).
            own()
                .update(Values::new().set("status", db::raw!("status")))
                .await?;
            let row = own()
                .select(["status", "database", "database_mode", "db_engine"])
                .use_write_connection()
                .first::<Row>()
                .await?;
            let Some(row) = row else {
                return Ok(Ok(DueDrop::Gone));
            };
            if let Err(why) = guard(&row, database) {
                return Ok(Err(why));
            }
            let schedule = || {
                conn.table(DELETIONS)
                    .filter(col("tenant_id").eq(id.as_str()))
            };
            if let Some(now) = due_at {
                let stored = schedule()
                    .select(["purge_after"])
                    .use_write_connection()
                    .first::<(i64,)>()
                    .await?;
                // A negative time is not one the package wrote.
                let due = stored.is_some_and(|(at,)| u64::try_from(at).is_ok_and(|at| at <= now));
                if !due {
                    return Ok(Ok(DueDrop::NotDue));
                }
            }
            // The rows first: what can fail in the database fails while the file is still there.
            schedule().delete().await?;
            conn.table("domains")
                .filter(col("tenant_id").eq(id.as_str()))
                .delete()
                .await?;
            own().delete().await?;
            match remove() {
                Ok(()) => Ok(Ok(DueDrop::Dropped)),
                // An error, so that the rows come back.
                Err(why) => {
                    kept = Some(why);
                    Err(laravel::Error::msg("refused"))
                }
            }
        })
        .await;
    match (done, kept) {
        (Ok(done), _) => done,
        (Err(_), Some(why)) => Err(why),
        (Err(error), None) => Err(failed("dropping the tenant")(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_stopped_dedicated_sqlite_tenant_with_this_database_passes() {
        let name = DatabaseName::new("tenant_acme").expect("a name");
        let row = |status: &str, database: &str, mode: &str, engine: Option<&str>| -> Row {
            (
                status.to_owned(),
                Some(database.to_owned()),
                Some(mode.to_owned()),
                engine.map(str::to_owned),
            )
        };
        for status in ["inactive", "suspended", "blocked"] {
            let fine = row(status, "tenant_acme", "dedicated", Some("sqlite"));
            assert!(guard(&fine, &name).is_ok(), "{status}");
        }
        assert!(guard(&row("inactive", "tenant_acme", "dedicated", None), &name).is_ok());
        for bad in [
            row("active", "tenant_acme", "dedicated", Some("sqlite")),
            row("unknown", "tenant_acme", "dedicated", Some("sqlite")),
            row("inactive", "tenant_other", "dedicated", Some("sqlite")),
            row("inactive", "tenant_acme", "default", Some("sqlite")),
            row("inactive", "tenant_acme", "dedicated", Some("mysql")),
        ] {
            assert!(guard(&bad, &name).is_err(), "{bad:?}");
        }
    }
}
