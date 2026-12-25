//! The private password file `pg_dump` and `pg_restore` read (`PGPASSFILE`).
//!
//! Same rules as the MySQL option file (`ops::backup::option_file`): a new directory with an
//! unpredictable name, for the current user only, and one file in it. The caller holds the value
//! until the tool has ended; dropping it removes both. `PGPASSWORD` is never used: other processes
//! of the machine can read a program's environment.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use super::endpoint;
use crate::ops::backup::BackupError;
use crate::ops::backup::option_file::{io_error, private_dir, restrict};
use crate::tenant::TenantDatabase;

/// One line, `host:port:database:user:password`. Dropping it removes the file.
#[derive(Debug)]
pub(crate) struct PassFile {
    dir: PathBuf,
    path: PathBuf,
}

/// `\` and `:` end or change a field, so both are escaped with a backslash.
fn field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | ':') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl PassFile {
    /// Writes the login of `db` under the system's temp directory.
    pub(crate) fn create(db: &TenantDatabase) -> Result<Self, BackupError> {
        Self::create_in(&std::env::temp_dir(), db)
    }

    pub(super) fn create_in(base: &Path, db: &TenantDatabase) -> Result<Self, BackupError> {
        let (host, port) = endpoint(db)?;
        let password = db.password.expose();
        if password.contains(['\n', '\r', '\0']) {
            return Err(BackupError::InvalidConnection(
                "password contains a line break or NUL, which a password file cannot hold",
            ));
        }
        let line = format!(
            "{}:{port}:{}:{}:{}\n",
            field(host),
            field(db.name.as_str()),
            field(&db.username),
            field(password)
        );
        let dir = private_dir(base)?;
        // From here on the guard removes whatever was created, on every error path.
        let file = Self {
            path: dir.join("pgpass.conf"),
            dir,
        };
        restrict(&file.dir)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut handle = options.open(&file.path).map_err(io_error)?;
        handle.write_all(line.as_bytes()).map_err(io_error)?;
        Ok(file)
    }

    /// The value of `PGPASSFILE`.
    pub(super) fn path_text(&self) -> Result<String, BackupError> {
        self.path.to_str().map(str::to_owned).ok_or_else(|| {
            BackupError::Io("password file: the temp directory is not valid text".to_owned())
        })
    }
}

impl Drop for PassFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.dir);
    }
}
