//! Writing and opening a backup file that has a manifest (SQLite, PostgreSQL).
//!
//! The order is that of a MySQL dump (`run`): the partial file is created exclusively and private,
//! filled, checked, synced and closed, then given its final name without ever overwriting a file.
//! The manifest gets its name first, so a backup under its final name always has one.

use std::fs::File;
use std::io::{Seek, Write as _};
use std::path::{Path, PathBuf};
#[cfg(any(feature = "sqlite", feature = "postgres"))]
use std::time::SystemTime;

use super::manifest::{Manifest, digest, manifest_path};
use super::partial::{Partial, partial_path};
use super::process::claim_file;
use super::{BackupError, plain_file_in};
use crate::ops::restore::resolve_inside;
use crate::tenant::{TenantDatabase, TenantId};

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(e.kind().to_string())
}

/// A backup being written: `<id>-<time>.<extension>.partial`. Dropping it removes the file.
pub(crate) struct Draft {
    target: PathBuf,
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    partial: PathBuf,
    /// Declared before the guard, so the file is closed before it is removed.
    file: File,
    guard: Partial,
}

impl Draft {
    pub(crate) fn begin(
        dir: &Path,
        tenant: &TenantId,
        unix_secs: u64,
        extension: &str,
    ) -> Result<Self, BackupError> {
        let name = format!("{}-{unix_secs}.{extension}", tenant.as_str());
        let target = plain_file_in(dir, &name)?;
        for taken in [&target, &manifest_path(&target)] {
            if taken.symlink_metadata().is_ok() {
                return Err(BackupError::AlreadyExists); // an earlier backup is never touched
            }
        }
        let partial = partial_path(&target);
        let file = claim_file(&partial)?;
        let guard = Partial::new(partial.clone());
        Ok(Self {
            target,
            #[cfg(any(feature = "sqlite", feature = "postgres"))]
            partial,
            file,
            guard,
        })
    }

    /// The path of the partial file, for a writer that opens files by name.
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    pub(crate) fn path(&self) -> &Path {
        &self.partial
    }

    /// The open partial file.
    #[cfg(feature = "laravel")]
    pub(crate) fn file(&mut self) -> &mut File {
        &mut self.file
    }

    /// Ends a backup that failed: the partial file is closed and removed.
    pub(crate) fn fail(self, err: BackupError) -> BackupError {
        drop(self.file);
        match self.guard.discard() {
            Ok(()) => err,
            Err(cleanup) => BackupError::CleanupFailed {
                original: err.to_string(),
                cleanup,
            },
        }
    }

    /// Writes the manifest of the finished file and gives both their names. Returns the backup file
    /// and a warning when a temporary name could not be removed.
    pub(crate) fn publish(
        mut self,
        engine: &str,
        tenant: &TenantId,
        db: &TenantDatabase,
        schema: Option<&str>,
    ) -> Result<(PathBuf, Option<String>), BackupError> {
        let summed = self
            .file
            .rewind()
            .map_err(io_error)
            .and_then(|()| digest(&mut self.file, |_| Ok(())))
            .and_then(|sum| self.file.sync_all().map(|()| sum).map_err(io_error));
        let (bytes, sha256) = match summed {
            Ok(sum) => sum,
            Err(err) => return Err(self.fail(err)),
        };
        let manifest = Manifest {
            tenant: tenant.as_str().to_owned(),
            engine: engine.to_owned(),
            database: db.name.as_str().to_owned(),
            schema: schema.map(str::to_owned),
            bytes,
            sha256,
        };
        let described = manifest_path(&self.target);
        if let Err(err) = write_private(&described, &manifest.text()) {
            return Err(self.fail(err));
        }
        drop(self.file); // close before the partial is linked
        let warning = self.guard.publish(&self.target).inspect_err(|_| {
            let _ = std::fs::remove_file(&described); // it describes nothing now
        })?;
        let warning = warning.map(|why| {
            format!("the backup is complete, but its temporary name could not be removed ({why})")
        });
        Ok((self.target, warning))
    }
}

/// Writes a small text file with a private partial file first, and never over another file.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), BackupError> {
    let partial = partial_path(path);
    let mut file = claim_file(&partial)?;
    let guard = Partial::new(partial);
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(io_error)?;
    drop(file);
    guard.publish(path).map(drop)
}

/// A backup file opened for a restore: one handle for every check and for the load.
pub(crate) struct Opened {
    pub(crate) real: PathBuf,
    pub(crate) file: File,
    pub(crate) manifest: Option<Manifest>,
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    len: u64,
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    modified: Option<SystemTime>,
}

impl Opened {
    /// Opens `name` in `dir`, which must be a regular file directly inside it.
    pub(crate) fn open(dir: &Path, name: &str) -> Result<Self, BackupError> {
        let real = resolve_inside(&plain_file_in(dir, name)?, dir)?;
        let file = File::open(&real).map_err(io_error)?;
        let metadata = file.metadata().map_err(io_error)?;
        if !metadata.is_file() {
            return Err(BackupError::UnsafePath("not a regular file"));
        }
        Ok(Self {
            manifest: Manifest::read(&real)?,
            #[cfg(any(feature = "sqlite", feature = "postgres"))]
            len: metadata.len(),
            #[cfg(any(feature = "sqlite", feature = "postgres"))]
            modified: metadata.modified().ok(),
            real,
            file,
        })
    }

    /// Whether the backup is this tenant's. `force` relaxes only the tenant and the database name,
    /// or stands in for a missing manifest, as it does for the header of a MySQL dump; never the
    /// engine.
    pub(crate) fn check_owner(
        &self,
        engine: &'static str,
        tenant: &TenantId,
        db: &TenantDatabase,
        force: bool,
    ) -> Result<(), BackupError> {
        let Some(manifest) = &self.manifest else {
            if force {
                return Ok(());
            }
            return Err(BackupError::DatabaseMismatch {
                expected: db.name.as_str().to_owned(),
                found: Vec::new(),
            });
        };
        if manifest.engine != engine {
            return Err(BackupError::WrongEngine {
                engine,
                file: format!("a backup of {:?}", manifest.engine),
            });
        }
        if force {
            return Ok(());
        }
        if manifest.tenant != tenant.as_str() {
            return Err(BackupError::OtherTenant {
                expected: tenant.as_str().to_owned(),
                found: format!("{:?}", manifest.tenant),
            });
        }
        if manifest.database != db.name.as_str() {
            return Err(BackupError::DatabaseMismatch {
                expected: db.name.as_str().to_owned(),
                found: vec![format!("{:?}", manifest.database)],
            });
        }
        Ok(())
    }

    /// Reads the whole file from its start, handing each block to `each`, and compares it with the
    /// manifest, when there is one. The handle is at the start again afterwards.
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    pub(crate) fn check_contents(
        &mut self,
        each: impl FnMut(&[u8]) -> Result<(), BackupError>,
    ) -> Result<(), BackupError> {
        self.file.rewind().map_err(io_error)?;
        let (bytes, sha256) = digest(&mut self.file, each)?;
        self.file.rewind().map_err(io_error)?;
        match &self.manifest {
            Some(m) if m.bytes != bytes || m.sha256 != sha256 => Err(BackupError::DamagedBackup(
                "it is not the file its manifest describes (cut short, changed or damaged)",
            )),
            _ => Ok(()),
        }
    }

    /// Fails when the file was written to since it was opened.
    #[cfg(any(feature = "sqlite", feature = "postgres"))]
    pub(crate) fn check_unchanged(&self) -> Result<(), BackupError> {
        let now = self.file.metadata().map_err(io_error)?;
        if now.len() == self.len && now.modified().ok() == self.modified {
            return Ok(());
        }
        Err(BackupError::UnsafePath(
            "the backup changed while it was checked",
        ))
    }
}
