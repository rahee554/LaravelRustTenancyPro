//! Dropping a SQLite tenant: its rows and its file, with the tenant's row held.

use std::path::Path;

use laravel::db::{self, Connection, Driver, Values, col};

use super::files;
use super::rows::{central, failed};
use crate::backend::{BackendError, BackendResult};
use crate::ops::admin::DueDrop;
use crate::sqlite::{MAIN_FILE_SQL, SqliteDirectory, dropping};
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

const DELETIONS: &str = "tenant_deletions";

/// What the decision reads from the held row.
type Row = (String, Option<String>, Option<String>, Option<String>, bool);

fn refused(text: &str) -> BackendError {
    BackendError::new(text)
}

/// The checks on the held row (the callers' own are advisory). `made`: whether an unfinished create
/// made the file.
fn guard(
    row: &Row,
    database: &DatabaseName,
    made: impl FnOnce() -> BackendResult<bool>,
) -> BackendResult<()> {
    let (status, stored, mode, engine, provisioning) = row;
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
    // Its file may be one that was there before, such as an earlier tenant's.
    if *provisioning && !made()? {
        return Err(refused(
            "refusing: the create of this tenant did not finish and did not make its database; \
             give the tenant up instead",
        ));
    }
    Ok(())
}

/// Whether `file` is the central database. A central file whose place cannot be told is an error.
async fn is_central(conn: &Connection, file: &Path) -> laravel::Result<BackendResult<bool>> {
    if conn.driver() != Driver::Sqlite {
        return Ok(Ok(false));
    }
    let reported = conn.query(MAIN_FILE_SQL).scalar::<String>().await?;
    let reported = reported.unwrap_or_default();
    // An in-memory database has no file.
    if reported.is_empty() || !file.exists() {
        return Ok(Ok(false));
    }
    let place = |path: &Path| {
        std::fs::canonicalize(path)
            .map_err(|_| refused("refusing: the place of the central database cannot be read"))
    };
    Ok(place(Path::new(&reported)).and_then(|central| Ok(central == place(file)?)))
}

/// Deletes the rows and the file. With `due_at`, only while the scheduled deletion of `id` is due
/// at that time. The file is moved aside in the transaction and removed after it, so a run that is
/// cut off or fails leaves the tenant with its data ([`dropping`]) or finished.
pub(super) async fn drop_tenant(
    on: &str,
    directory: &SqliteDirectory,
    id: &TenantId,
    database: &DatabaseName,
    due_at: Option<u64>,
) -> BackendResult<DueDrop> {
    let conn = central(on)?;
    let file = files::place(directory, id, database)?;
    let mut kept = None;
    let mut moved = false;
    let done = conn
        .transaction(async |_| {
            let own = || conn.table("tenants").filter(col("id").eq(id.as_str()));
            // A write that changes nothing takes the lock on every engine (`rows::holding`).
            own()
                .update(Values::new().set("status", db::raw!("status")))
                .await?;
            let row = own()
                .select([
                    "status",
                    "database",
                    "database_mode",
                    "db_engine",
                    "provisioning",
                ])
                .use_write_connection()
                .first::<Row>()
                .await?;
            let Some(row) = row else {
                return Ok(Ok(DueDrop::Gone));
            };
            // What a drop that was cut off left, before anything is decided on the files.
            let made = || {
                dropping::put_back(&file)?;
                files::made(directory, id, database)
            };
            if let Err(why) = guard(&row, database, made) {
                return Ok(Err(why));
            }
            match is_central(&conn, &file).await? {
                Ok(false) => {}
                Ok(true) => return Ok(Err(refused("refusing: this is the central database"))),
                Err(why) => return Ok(Err(why)),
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
            moved = true;
            dropping::put_back(&file)
                .and_then(|()| dropping::set_aside(&file))
                .map(|()| Ok(DueDrop::Dropped))
                .map_err(|why| {
                    // An error, so that the rows come back.
                    kept = Some(why);
                    laravel::Error::msg("refused")
                })
        })
        .await;
    let error = match (done, kept) {
        (Ok(Ok(DueDrop::Dropped)), _) => {
            finish(&file);
            return Ok(DueDrop::Dropped);
        }
        (Ok(done), _) => return done,
        (Err(_), Some(why)) => why,
        (Err(error), None) => failed("dropping the tenant")(error),
    };
    if moved {
        // A failed commit may have been carried out: the row says so. When that cannot be read
        // now, the next use of the tenant puts the file back.
        match dropping::settle(on, &file, id, database).await {
            Ok(true) => {}
            Ok(false) => {
                finish(&file);
                return Ok(DueDrop::Dropped);
            }
            Err(why) => tracing::error!(%why, "a tenant database is still moved aside"),
        }
    }
    Err(error)
}

/// The tenant is gone, whatever happens here. What stays is removed when its id is used again.
fn finish(file: &Path) {
    if let Err(why) = dropping::discard(file) {
        tracing::error!(%why, "the file of a dropped tenant is still in its folder");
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
                false,
            )
        };
        let guard = |row: &Row, name: &DatabaseName| guard(row, name, || Ok(false));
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

    #[test]
    fn an_unfinished_tenant_passes_only_with_a_file_its_create_made() {
        let name = DatabaseName::new("tenant_acme").expect("a name");
        let text = |text: &str| Some(text.to_owned());
        let status = "inactive".to_owned();
        let row = (status, text("tenant_acme"), text("dedicated"), None, true);
        assert!(guard(&row, &name, || Ok(true)).is_ok());
        assert!(guard(&row, &name, || Ok(false)).is_err());
        assert!(guard(&row, &name, || Err(refused("unread"))).is_err());
    }
}
