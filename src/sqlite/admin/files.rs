//! The file of a tenant being created. A second, empty file beside it (`<name>.creating`) records
//! that this create made it, so an interrupted create never takes over a file it did not make,
//! such as one left by an earlier tenant of the same id.

use std::fs::OpenOptions;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

use crate::backend::{BackendError, BackendResult};
use crate::sqlite::{SqliteDirectory, SqliteError, TenantFile};
use crate::tenant::{DatabaseName, TenantId};

/// What SQLite keeps beside a database.
const SIDE_FILES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// `SqliteError` holds no path.
fn refused(error: SqliteError) -> BackendError {
    BackendError::new(error.to_string())
}

/// The kind only: the text of an I/O error may name a path.
fn failed(what: &str, error: &Error) -> BackendError {
    BackendError::new(format!("{what} failed ({:?})", error.kind()))
}

fn place(
    directory: &SqliteDirectory,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<PathBuf> {
    let file = TenantFile::for_tenant(directory, id, name).map_err(refused)?;
    Ok(file.path().to_path_buf())
}

fn marker(file: &Path) -> PathBuf {
    file.with_extension("creating")
}

/// An answer the system does not give is an error, never "no".
fn is_there(path: &Path) -> BackendResult<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(failed("looking for the tenant database", &error)),
    }
}

fn make_empty(path: &Path) -> std::io::Result<()> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(drop)
}

pub(super) fn exists(
    directory: &SqliteDirectory,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<bool> {
    is_there(&place(directory, id, name)?)
}

/// Whether an unfinished create made the file.
pub(super) fn made(
    directory: &SqliteDirectory,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<bool> {
    is_there(&marker(&place(directory, id, name)?))
}

/// Makes the empty file, which SQLite reads as an empty database. Fails when there is one.
pub(super) fn create(
    directory: &SqliteDirectory,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<()> {
    directory.create_folder(id).map_err(refused)?;
    let file = place(directory, id, name)?;
    make_empty(&file).map_err(|e| failed("creating the tenant database", &e))?;
    match make_empty(&marker(&file)) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => {
            // This call made the file a moment ago and nothing has opened it.
            let _ = std::fs::remove_file(&file);
            Err(failed("recording the new tenant database", &error))
        }
        _ => Ok(()),
    }
}

/// Removes the file and what is beside it. What is already gone counts as removed.
pub(super) fn remove(
    directory: &SqliteDirectory,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<()> {
    let file = place(directory, id, name)?;
    let beside = SIDE_FILES.map(|suffix| {
        let mut name = file.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    });
    // The marker last: until everything is gone, the row may still own what is left.
    for path in beside.into_iter().chain([file.clone(), marker(&file)]) {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                return Err(failed("removing the tenant database", &error));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Removes the record that a create made the file. It must be gone when a row for `name` is
/// reserved: one left by an earlier create would let the new tenant take that tenant's file over.
pub(super) fn forget_made(
    directory: &SqliteDirectory,
    id: &TenantId,
    name: &DatabaseName,
) -> BackendResult<()> {
    match std::fs::remove_file(marker(&place(directory, id, name)?)) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(failed("removing the record of an earlier create", &error))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_was_there_is_never_taken_over() {
        let base = std::env::temp_dir().join(format!("tp_sqlite_admin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("a folder");
        let directory = SqliteDirectory::new(&base).expect("a directory");
        let id = TenantId::new("acme").expect("an id");
        let name = DatabaseName::new("tenant_acme").expect("a name");

        assert_eq!(exists(&directory, &id, &name), Ok(false));
        create(&directory, &id, &name).expect("creates");
        assert_eq!(made(&directory, &id, &name), Ok(true));
        let again = create(&directory, &id, &name).expect_err("there is one");
        assert!(!again.to_string().contains("tp_sqlite_admin"), "{again}");

        forget_made(&directory, &id, &name).expect("removes the record");
        forget_made(&directory, &id, &name).expect("again");
        assert_eq!(exists(&directory, &id, &name), Ok(true));
        assert_eq!(made(&directory, &id, &name), Ok(false));
        remove(&directory, &id, &name).expect("removes");
        remove(&directory, &id, &name).expect("again");
        assert_eq!(exists(&directory, &id, &name), Ok(false));
        let _ = std::fs::remove_dir_all(&base);
    }
}
