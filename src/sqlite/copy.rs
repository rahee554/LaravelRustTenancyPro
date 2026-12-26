//! Copying one SQLite database over another with SQLite's online backup API, and checking a file.
//!
//! The API works on open databases. The source is read as one snapshot, with what is still in its
//! `-wal` file, and the target is written in one transaction through SQLite's own locks and journal:
//!
//! - other connections to the target, in this process or another, wait for the write and then see
//!   the new data. None of them keeps an old file, because the file is never swapped, so nothing has
//!   to be closed first, no stale `-wal` or `-shm` can be applied to a new file, and Windows' ban on
//!   replacing an open file does not matter;
//! - a copy that fails, is stopped or is cut off by a crash is rolled back by SQLite.
//!
//! No SQL from a copied file runs here, except that `integrity_check` evaluates its CHECK constraints
//! and index expressions, with `trusted_schema` off.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::ops::backup::BackupError;
use crate::ops::backup::offload::Cancel;

/// Added to the file's name for the copy that a restore checks before it takes the file's place.
pub(crate) const RESTORING: &str = ".restoring";

/// Pages copied between two looks at the cancel flag: 8 MiB of the usual 4 KiB pages.
const PAGES: i32 = 2048;
/// How long a locked database is tried again before the copy gives up.
const LOCK_WAIT: Duration = Duration::from_secs(15);
const PAUSE: Duration = Duration::from_millis(50);
/// The first bytes of every SQLite file.
pub(crate) const MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Fixed text and SQLite's own result: a message of rusqlite can hold a path or a value.
fn failed(error: &rusqlite::Error) -> BackupError {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => BackupError::DatabaseInUse,
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => {
            BackupError::DamagedBackup("SQLite cannot read it (not a database, or damaged)")
        }
        Some(code) => BackupError::Io(format!("SQLite: {code:?}")),
        None => BackupError::Io("SQLite: unexpected answer".to_owned()),
    }
}

/// Opens an existing file for reading and writing. Never creates one, never follows a link
/// (SQLite refuses one in any part of the path), never reads the path as a URI.
fn open(path: &Path) -> Result<Connection, BackupError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| failed(&e))?;
    conn.busy_timeout(Duration::from_millis(250))
        .map_err(|e| failed(&e))?;
    conn.execute_batch("PRAGMA trusted_schema = OFF; PRAGMA cell_size_check = ON;")
        .map_err(|e| failed(&e))?;
    Ok(conn)
}

/// Opens the live database and reads from it once, waiting while it is locked. The last connection
/// of a database with a write-ahead log locks the file while it closes, and the server closes
/// connections in the background. Once this one has read, no close can lock it out again.
fn open_live(path: &Path, cancel: &Cancel) -> Result<Connection, BackupError> {
    let since = Instant::now();
    loop {
        cancel.check()?;
        let opened = open(path).and_then(|conn| {
            pragma::<i64>(&conn, "SELECT count(*) FROM sqlite_schema")?;
            Ok(conn)
        });
        match opened {
            Err(BackupError::DatabaseInUse) if since.elapsed() < LOCK_WAIT => {
                std::thread::sleep(PAUSE);
            }
            done => return done,
        }
    }
}

fn pragma<T: rusqlite::types::FromSql>(conn: &Connection, sql: &str) -> Result<T, BackupError> {
    conn.query_row(sql, [], |row| row.get(0))
        .map_err(|e| failed(&e))
}

/// Copies every page of the database `from` over the database `to`, both existing files (an empty
/// `to` is a new database). All or nothing for `to`.
fn copy(from: &Connection, to: &mut Connection, cancel: &Cancel) -> Result<(), BackupError> {
    // One read transaction for the whole copy: a writer in between neither changes what is copied
    // nor makes the copy start again.
    from.execute_batch("BEGIN").map_err(|e| failed(&e))?;
    pragma::<i64>(from, "SELECT count(*) FROM sqlite_schema")?;
    let backup = Backup::new(from, to).map_err(|e| failed(&e))?;
    let mut locked_since: Option<Instant> = None;
    loop {
        cancel.check()?; // dropping an unfinished backup rolls the target back
        match backup.step(PAGES).map_err(|e| failed(&e))? {
            StepResult::Done => return Ok(()),
            StepResult::More => locked_since = None,
            // `Busy` and `Locked`, and what a later version may add: try again for a while.
            _ => {
                if locked_since.get_or_insert_with(Instant::now).elapsed() >= LOCK_WAIT {
                    return Err(BackupError::DatabaseInUse);
                }
                std::thread::sleep(PAUSE);
            }
        }
    }
}

/// Copies the live database `live` into the empty file `target`, which ends up as one
/// self-contained file: no write-ahead log.
pub(crate) fn save(live: &Path, target: &Path, cancel: &Cancel) -> Result<(), BackupError> {
    // The directory may be reached through a link, which `open` refuses anywhere in a path; the file
    // itself was just created by the caller.
    let target = &target
        .canonicalize()
        .map_err(|e| BackupError::Io(e.kind().to_string()))?;
    let from = open_live(live, cancel).map_err(not_the_backup)?;
    let mut to = open(target)?;
    copy(&from, &mut to, cancel).map_err(not_the_backup)?;
    drop(from);
    drop(to);
    check(target)
}

/// While a backup is written, a damaged file is the tenant's own database.
fn not_the_backup(err: BackupError) -> BackupError {
    match err {
        BackupError::DamagedBackup(_) => BackupError::Refused(
            "the tenant's database is damaged: SQLite cannot read it, so no backup can be made of it"
                .to_owned(),
        ),
        other => other,
    }
}

/// Checks a whole database file that nothing else has open, and turns its write-ahead log off, so
/// that it is complete in itself.
pub(crate) fn check(path: &Path) -> Result<(), BackupError> {
    let conn = open(path)?;
    let mode: String = pragma(&conn, "PRAGMA journal_mode = DELETE")?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(BackupError::DamagedBackup(
            "its write-ahead log cannot be turned off",
        ));
    }
    let answer: String = pragma(&conn, "PRAGMA integrity_check(1)")?;
    if answer == "ok" {
        Ok(())
    } else {
        Err(BackupError::DamagedBackup(
            "SQLite's integrity check failed",
        ))
    }
}

/// How many triggers the checked database file `path` holds. Reads the schema only; runs none.
pub(crate) fn triggers(path: &Path) -> Result<i64, BackupError> {
    let count = "SELECT count(*) FROM sqlite_schema WHERE type = 'trigger'";
    // As in `save`: the directory may be reached through a link.
    let path = path
        .canonicalize()
        .map_err(|e| BackupError::Io(e.kind().to_string()))?;
    pragma(&open(&path)?, count)
}

/// Loads the checked database `from` over the live database `live`, in one transaction of `live`.
/// Connections that have `live` open stay valid and see the new data. The live database keeps its
/// journal mode.
pub(crate) fn load(from: &Path, live: &Path, cancel: &Cancel) -> Result<(), BackupError> {
    let source = open(from)?;
    let mut target = open(live).map_err(damaged_live)?;
    let mode: String = pragma(&target, "PRAGMA journal_mode").map_err(damaged_live)?;
    let wal = mode.eq_ignore_ascii_case("wal");
    let size = |conn| pragma::<i64>(conn, "PRAGMA page_size");
    let resize = wal && size(&source)? != size(&target)?;
    if resize {
        // SQLite cannot change the page size of a database with a write-ahead log. Turning the log
        // off needs the file alone, so this fails while another connection has it open.
        let mode: String = pragma(&target, "PRAGMA journal_mode = DELETE")?;
        if !mode.eq_ignore_ascii_case("delete") {
            return Err(BackupError::DatabaseInUse);
        }
    }
    let copied = copy(&source, &mut target, cancel);
    if resize {
        let _ = pragma::<String>(&target, "PRAGMA journal_mode = WAL");
    }
    copied?;
    if wal {
        // Moves the restored pages into the file itself. A reader can hold this up; SQLite does it
        // later then, so the outcome does not matter.
        let _ = pragma::<i64>(&target, "PRAGMA wal_checkpoint(TRUNCATE)");
    }
    Ok(())
}

/// While a backup is loaded, a file SQLite cannot open is the one to be replaced.
fn damaged_live(err: BackupError) -> BackupError {
    match err {
        BackupError::DamagedBackup(_) => BackupError::Refused(
            "the tenant's current database file is damaged beyond opening; move it and its -wal and \
             -shm files away, then restore with --no-backup"
                .to_owned(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests;
