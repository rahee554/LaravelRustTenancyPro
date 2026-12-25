//! A drop moves the tenant's file aside (`<name>.sqlite.dropping`) while the central row is held,
//! and removes it once the row is gone. After a crash the row decides. While it exists, the next use
//! of the tenant puts the file back ([`recover`]). Without it, the file is removed by the next purge
//! (`sweep`) or when a tenant with that id is created.

use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

use laravel::db::{self, Connection, Values, col};

use super::{SqliteDirectory, TenantFile};
use crate::backend::{BackendError, BackendResult};
use crate::optional::optional;
use crate::tenant::{DatabaseName, TenantId};

/// What SQLite keeps beside a database.
pub(super) const SIDE_FILES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Windows neither moves nor removes a file that another process, or a pool of this one, has open.
fn in_use(error: &Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    cfg!(windows) && error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
}

/// The central connection of the registered admin, for work that names none. Without it that is the
/// application's default connection.
pub(crate) struct CentralName(pub(crate) String);

pub(super) async fn central() -> BackendResult<Connection> {
    let named = optional::<CentralName>()
        .await
        .map_err(|_| BackendError::new("the central connection could not be looked up"))?;
    let name = match named {
        Some(named) => named.0.clone(),
        None => laravel::config().database.default.clone(),
    };
    connection(&name)
}

fn connection(name: &str) -> BackendResult<Connection> {
    db::connection(name)
        .map_err(|_| BackendError::new("the central database connection is unavailable"))
}

/// The kind only: the text of an I/O error may name a path.
pub(super) fn failed(what: &str, error: &Error) -> BackendError {
    if in_use(error) {
        return BackendError::new(format!(
            "{what} failed: its database file is in use, probably by a server that served the \
             tenant a short time ago. It closes when the tenant's connections were idle for \
             TENANCY_PRO_POOL_IDLE_TIMEOUT seconds (300 by default), or when that server stops"
        ));
    }
    BackendError::new(format!("{what} failed ({:?})", error.kind()))
}

/// An answer the system does not give is an error, never "no".
pub(super) fn is_there(path: &Path) -> BackendResult<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(failed("looking for the tenant database", &error)),
    }
}

/// The record that an unfinished create made the file.
pub(super) fn marker(file: &Path) -> PathBuf {
    file.with_extension("creating")
}

pub(super) fn beside(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Added to the file's name for the copy that a restore checks before it takes the file's place.
pub(crate) const RESTORING: &str = ".restoring";

fn aside(file: &Path) -> PathBuf {
    beside(file, ".dropping")
}

/// Each file with its place aside, in the order they leave: the database first and, as they come
/// back in the opposite order, last. So while the database is aside, whatever else is still aside
/// can be put back, however often that is cut off.
pub(crate) fn moves(file: &Path) -> Vec<(PathBuf, PathBuf)> {
    let aside = aside(file);
    let mut all = vec![(file.to_path_buf(), aside.clone())];
    all.extend(SIDE_FILES.map(|side| (beside(file, side), beside(&aside, side))));
    all.push((marker(file), beside(&aside, "-creating")));
    all
}

/// Moves a file that may not exist.
fn shift(from: &Path, to: &Path) -> BackendResult<()> {
    match std::fs::rename(from, to) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(failed("moving the tenant database", &error))
        }
        _ => Ok(()),
    }
}

/// Moves the database and what is beside it aside. After an error, [`put_back`] undoes it.
pub(super) fn set_aside(file: &Path) -> BackendResult<()> {
    if is_there(file)? {
        // Left by an earlier tenant: with this one's database it must not come back.
        discard(file)?;
    }
    moves(file)
        .iter()
        .try_for_each(|(from, to)| shift(from, to))
}

/// Whether the database is aside and nothing is in its place.
fn is_aside(file: &Path) -> BackendResult<bool> {
    Ok(!is_there(file)? && is_there(&aside(file))?)
}

/// Undoes [`set_aside`], also one that was cut off. Only while the tenant's row is held.
pub(super) fn put_back(file: &Path) -> BackendResult<()> {
    if !is_aside(file)? {
        return Ok(());
    }
    moves(file)
        .iter()
        .rev()
        .try_for_each(|(to, from)| shift(from, to))
}

/// Removes what was moved aside, and the copy a restore that was cut off left. Only when the tenant
/// of these files is gone, or is being dropped.
pub(super) fn discard(file: &Path) -> BackendResult<()> {
    let copy = beside(file, RESTORING);
    let copies = SIDE_FILES.map(|side| beside(&copy, side));
    let aside = moves(file).into_iter().map(|(_, aside)| aside);
    for path in aside.chain(copies).chain([copy]) {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                return Err(failed("removing the dropped database", &error));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Undoes a drop of `id` that was cut off, while its row is there. A drop that is still running holds the row,
/// so this waits for it. Costs two looks at the folder when the tenant's file is not in its place,
/// one when it is.
pub(crate) async fn recover(
    directory: &SqliteDirectory,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<()> {
    let file = TenantFile::for_tenant(directory, id, name)
        .map_err(|error| BackendError::new(error.to_string()))?;
    if is_aside(file.path())? {
        settle_on(central().await?, file.path(), id, name).await?;
    }
    Ok(())
}

/// Holds the row of `id`: puts the file back while there is one. `false`: there is none.
pub(super) async fn settle(
    on: &str,
    file: &Path,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<bool> {
    settle_on(connection(on)?, file, id, name).await
}

async fn settle_on(
    conn: Connection,
    file: &Path,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<bool> {
    conn.transaction(async |_| {
        let own = || conn.table("tenants").filter(col("id").eq(id.as_str()));
        // A write that changes nothing takes the lock on every engine.
        own()
            .update(Values::new().set("status", db::raw!("status")))
            .await?;
        let row = own()
            .select(["database"])
            .use_write_connection()
            .first::<(Option<String>,)>()
            .await?;
        Ok(match row {
            None => Ok(false),
            Some((stored,)) if stored.as_deref() == Some(name.as_str()) => {
                put_back(file).map(|()| true)
            }
            Some(_) => Err(BackendError::new(
                "refusing: the tenant row names another database",
            )),
        })
    })
    .await
    .map_err(|_| BackendError::new("putting a tenant database back failed"))?
}
