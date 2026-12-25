//! Removes what a drop left when its process ended between the commit and the removal of the file:
//! `<name>.sqlite.dropping` of a tenant that has no row any more.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use laravel::db::{self, Connection, Values};

use super::directory::Layout;
use super::dropping::{central, discard, failed};
use super::{SqliteDirectory, TenantFile};
use crate::backend::{BackendError, BackendResult};
use crate::middleware::{TenantEngine, registered_engines};
use crate::pool::ConnectionEngine;
use crate::tenant::{DatabaseName, TenantId};

/// No tenant's id: `~` is not allowed in one.
const NOBODY: &str = "~dropping";

/// Whose row a file belongs to.
enum Owner {
    /// The tenant whose folder it is in.
    Tenant(TenantId),
    /// In the flat layout only the name says it.
    Database(DatabaseName),
}

/// Looks through the folders of the application's SQLite tenants. Whatever goes wrong is logged and
/// tried again by the next purge.
pub(crate) async fn sweep() {
    let engines = registered_engines().await.ok().flatten();
    let engine = engines
        .as_ref()
        .and_then(|engines| engines.get(ConnectionEngine::Sqlite));
    if let Some(TenantEngine::Sqlite(directory)) = engine
        && let Err(why) = sweep_in(directory).await
    {
        tracing::error!(%why, "the files of dropped tenants could not be looked for");
    }
}

pub(crate) async fn sweep_in(directory: &SqliteDirectory) -> BackendResult<()> {
    for (owner, file) in left(directory)? {
        if let Err(why) = remove_unowned(&owner, &file).await {
            tracing::error!(%why, "the file of a dropped tenant is still in its folder");
        }
    }
    Ok(())
}

/// Every place that has something moved aside.
fn left(directory: &SqliteDirectory) -> BackendResult<Vec<(Owner, PathBuf)>> {
    let refused = |error: super::SqliteError| BackendError::new(error.to_string());
    directory.ensure_unchanged().map_err(refused)?;
    let mut found = Vec::new();
    if directory.layout() == Layout::Flat {
        for name in names(directory.path())? {
            let file = TenantFile::new(directory, &name).map_err(refused)?;
            found.push((Owner::Database(name), file.path().to_path_buf()));
        }
        return Ok(found);
    }
    for id in entries(directory.path())? {
        let Ok(id) = TenantId::new(id) else {
            continue;
        };
        // One folder that is refused must not keep the others from being looked at.
        let Ok(folder) = directory.folder_of(&id) else {
            continue;
        };
        for name in names(&folder)? {
            if let Ok(file) = TenantFile::for_tenant(directory, &id, &name) {
                let owner = Owner::Tenant(id.clone());
                found.push((owner, file.path().to_path_buf()));
            }
        }
    }
    Ok(found)
}

/// The databases in `folder` of which something was moved aside.
fn names(folder: &Path) -> BackendResult<Vec<DatabaseName>> {
    let entries = entries(folder)?;
    let databases = entries
        .iter()
        .filter_map(|entry| Some(entry.split_once(".sqlite.dropping")?.0));
    // The database and what is beside it are one.
    let databases: BTreeSet<&str> = databases.collect();
    let names = databases.into_iter().map(DatabaseName::new);
    Ok(names.filter_map(Result::ok).collect())
}

/// The names in `folder`; none when there is no such folder.
fn entries(folder: &Path) -> BackendResult<Vec<String>> {
    let unread = |error: std::io::Error| failed("reading a tenant folder", &error);
    let entries = match std::fs::read_dir(folder) {
        Err(error) if is_no_folder(&error) => return Ok(Vec::new()),
        other => other.map_err(unread)?,
    };
    let names = entries.map(|entry| entry.map(|entry| entry.file_name().into_string().ok()));
    let names: Result<Vec<_>, _> = names.collect();
    Ok(names.map_err(unread)?.into_iter().flatten().collect())
}

fn is_no_folder(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    matches!(error.kind(), NotFound | NotADirectory)
}

/// Removes what is aside of `file` when no row is its owner's. A row is stored for the time that
/// takes and never committed, so that nobody can create a tenant in that place meanwhile. With an
/// owner that is refused as a duplicate, after waiting for a drop that still holds the row.
async fn remove_unowned(owner: &Owner, file: &Path) -> BackendResult<()> {
    let conn = central().await?;
    let mut removed = None;
    let done = hold(&conn, owner, || {
        removed = Some(discard(file));
    })
    .await;
    match (removed, done) {
        (Some(removed), _) => removed,
        (None, Err(error)) if db::is_unique_violation(&error) => Ok(()),
        (None, _) => Err(BackendError::new("reserving a dropped tenant's id failed")),
    }
}

/// Runs `work` while the owner's place among the tenants is taken. Always ends with an error, which
/// takes the row back.
async fn hold(conn: &Connection, owner: &Owner, work: impl FnOnce()) -> laravel::Result<()> {
    let (id, database) = match owner {
        Owner::Tenant(id) => (id.as_str(), None),
        Owner::Database(name) => (NOBODY, Some(name.as_str())),
    };
    let row = Values::new()
        .set("id", id)
        .set("database", database)
        .set("status", "inactive")
        .set("provisioning", true);
    conn.transaction(async |_| {
        conn.table("tenants").insert(row).await?;
        work();
        Err(laravel::Error::msg("taken back"))
    })
    .await
}
