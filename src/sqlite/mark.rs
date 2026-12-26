//! The mark ([`crate::identity`]) in a SQLite file: reading it without changing the tenant's files,
//! and writing it into the copy a restore is about to load.
//!
//! An ordinary connection changes files by being closed: the last one moves the write-ahead log into
//! the database and deletes it, or deletes a log it cannot use. So a refused or failed drop would
//! leave other files than it found. [`read`] opens the file read-only, which never does that:
//!
//! - A log that holds something is read with it, so a mark that is only there counts.
//! - Without one, a database in WAL mode is complete in itself and is opened as immutable; otherwise
//!   SQLite would make an empty log and index beside it.
//! - The `-shm` file is SQLite's index of the log and is made again whenever nobody has the database
//!   open. [`Index::Keep`] leaves it as it is too. When there is a log without one, SQLite has to make
//!   it, and an index can stay behind; the database and the log are not changed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension as _};

use super::copy::MAGIC;
use crate::identity::restoring::{COLUMNS, MARKED, UNFINISHED};
use crate::identity::{IdentityError, MARK_TABLE, MarkState, state_of};
use crate::ops::backup::BackupError;
use crate::tenant::TenantId;

/// Whether a stale `-shm` may be made again while the mark is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "laravel"), allow(dead_code))]
pub(crate) enum Index {
    /// As any connection does. For a tenant that may be in use: SQLite shares the index between the
    /// connections of a process, and a read-only one could make a connection that is opened at the
    /// same moment read-only too.
    Renew,
    /// Leave it as it is. For a tenant that nobody uses, before a drop.
    Keep,
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// `path` as SQLite reads it in a URI, with every special byte encoded.
fn uri(path: &Path, options: &str) -> std::io::Result<String> {
    let path = std::path::absolute(path)?;
    let mut bytes = path.as_os_str().as_encoded_bytes().to_vec();
    if cfg!(windows) {
        for byte in &mut bytes {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
        if bytes.starts_with(b"//?/UNC/") {
            bytes.splice(..8, *b"//");
        } else if bytes.starts_with(b"//?/") {
            bytes.drain(..4);
        }
    }
    let mut out = String::from("file://");
    if !bytes.starts_with(b"/") {
        out.push('/'); // a drive letter
    }
    for byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/:._-~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(format!("{out}?{options}"))
}

fn connect(path: &Path, options: &str) -> rusqlite::Result<Connection> {
    let uri = uri(path, options).map_err(|_| rusqlite::Error::InvalidPath(path.to_owned()))?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(uri, flags)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA trusted_schema = OFF;")?;
    Ok(conn)
}

/// The row that counts: the mark, or the one of a restore that is not finished.
fn row(conn: &Connection) -> rusqlite::Result<Option<(i64, String)>> {
    let sql = format!(
        "SELECT id, tenant_id FROM {MARK_TABLE} WHERE id IN ({MARKED}, {UNFINISHED}) \
         ORDER BY id LIMIT 1"
    );
    let found = conn
        .query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional();
    match found {
        Err(rusqlite::Error::SqliteFailure(_, Some(text))) if text.starts_with("no such table") => {
            Ok(None)
        }
        Err(rusqlite::Error::SqlInputError { msg, .. }) if msg.starts_with("no such table") => {
            Ok(None)
        }
        other => other,
    }
}

/// The first 20 bytes; fewer when the file is shorter.
fn head(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(20);
    std::fs::File::open(path)?.take(20).read_to_end(&mut head)?;
    Ok(head)
}

/// What the database file `path` says about `tenant`. Changes nothing but, at most, the `-shm` file
/// (see [`Index`]). [`MarkState::NoDatabase`]: there is no file, or SQLite cannot read it.
///
/// # Errors
///
/// [`IdentityError::Unavailable`]: it is locked, or cannot be opened now.
#[cfg_attr(not(feature = "laravel"), allow(dead_code))]
pub(crate) fn read(
    path: &Path,
    tenant: &TenantId,
    index: Index,
) -> Result<MarkState, IdentityError> {
    let head = match head(path) {
        Ok(head) => head,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(MarkState::NoDatabase),
        Err(_) => return Err(IdentityError::Unavailable),
    };
    if head.is_empty() {
        return Ok(MarkState::Missing); // a database that nothing was written to
    }
    if !head.starts_with(MAGIC) {
        return Ok(MarkState::NoDatabase);
    }
    let there = |suffix| match beside(path, suffix).metadata() {
        Ok(found) => Ok(Some(found.len())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(IdentityError::Unavailable),
    };
    let logged = there("-wal")?.is_some_and(|size| size > 0);
    // The read version in the header: 2 is WAL.
    let options = if logged && index == Index::Keep && there("-shm")?.is_some() {
        "mode=ro&readonly_shm=1"
    } else if !logged && head.get(19) == Some(&2) {
        "mode=ro&immutable=1"
    } else {
        "mode=ro"
    };
    match connect(path, options).and_then(|conn| row(&conn)) {
        Ok(found) => Ok(state_of(found, tenant)),
        Err(error) => match error.sqlite_error_code() {
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => Ok(MarkState::NoDatabase),
            _ => Err(IdentityError::Unavailable),
        },
    }
}

/// Marks the checked copy of a backup as `tenant`'s, before it is loaded. The copy of another
/// tenant's database is refused without `force`. Runs nothing the copy brought: its table of this
/// name is dropped with its triggers.
pub(crate) fn stamp(copy: &Path, tenant: &TenantId, force: bool) -> Result<(), BackupError> {
    let bad = |_| BackupError::DamagedBackup("its mark cannot be replaced");
    let mut conn = Connection::open_with_flags(
        copy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(bad)?;
    conn.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA foreign_keys = OFF;")
        .map_err(bad)?;
    if !force && let MarkState::Other(_) = state_of(row(&conn).map_err(bad)?, tenant) {
        return Err(BackupError::Refused(
            "the backup is marked as another tenant's; restore refused (--force restores it as \
             this tenant's data)"
                .to_owned(),
        ));
    }
    let all = conn.transaction().map_err(bad)?;
    all.execute_batch(&format!(
        "DROP TABLE IF EXISTS main.{MARK_TABLE}; CREATE TABLE main.{MARK_TABLE} {COLUMNS};"
    ))
    .map_err(bad)?;
    all.execute(
        &format!("INSERT INTO main.{MARK_TABLE} (id, tenant_id) VALUES ({MARKED}, ?1)"),
        [tenant.as_str()],
    )
    .map_err(bad)?;
    all.commit().map_err(bad)
}

#[cfg(test)]
mod tests;
