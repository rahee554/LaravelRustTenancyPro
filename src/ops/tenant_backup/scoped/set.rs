//! The small file `<id>-<time>.both` that joins a database backup and an archive of files.
//!
//! It names the two files beside it with their lengths and checksums, and is written last. So a run
//! that ends early leaves a database backup, and perhaps an archive, that are each whole and usable
//! alone, and never a set with a part missing.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::ops::backup::files::write_private;
use crate::ops::backup::manifest::{Manifest, digest};
use crate::ops::backup::offload::Cancel;
use crate::ops::backup::scope::{FILES_EXTENSION, SET_EXTENSION};
use crate::ops::backup::{BackupError, plain_file_in};
use crate::ops::restore::resolve_inside;
use crate::tenant::{TenantDatabase, TenantId};

const HEADER: &str = "tenancy-pro-backup-set: 1\nscope: both";
/// Far above any set written here.
const MAX_BYTES: u64 = 4096;

const UNREADABLE: BackupError =
    BackupError::DamagedBackup("it is not a list of two backups as this package writes it");
const CHANGED: BackupError =
    BackupError::DamagedBackup("a backup it names is not the file it describes, or is missing");

/// One of the two files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Part {
    pub(super) file: String,
    pub(super) bytes: u64,
    pub(super) sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BackupSet {
    pub(super) tenant: String,
    pub(super) database_name: String,
    pub(super) database: Part,
    pub(super) files: Part,
}

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(format!("backup set: {}", e.kind()))
}

pub(super) fn file_name(tenant: &TenantId, unix_secs: u64, extension: &str) -> String {
    format!("{}-{unix_secs}.{extension}", tenant.as_str())
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Part {
    fn text(&self, key: &str) -> String {
        format!(
            "{key}: {}\n{key}-bytes: {}\n{key}-sha256: {}\n",
            self.file, self.bytes, self.sha256
        )
    }

    /// The file as it is now, read to its end.
    fn read(path: &Path, cancel: &Cancel) -> Result<Self, BackupError> {
        let mut file = std::fs::File::open(path).map_err(io_error)?;
        let (bytes, sha256) = digest(&mut file, |_| cancel.check())?;
        Ok(Self {
            file: name_of(path),
            bytes,
            sha256,
        })
    }
}

impl BackupSet {
    fn text(&self) -> String {
        format!(
            "{HEADER}\ntenant: {}\ndatabase-name: {}\n{}{}",
            self.tenant,
            self.database_name,
            self.database.text("database"),
            self.files.text("files")
        )
    }

    /// Exactly the text [`text`](Self::text) writes; anything else is refused.
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.strip_prefix(HEADER)?.strip_prefix('\n')?.lines();
        let mut value = |key: &str| {
            let value = lines.next()?.strip_prefix(key)?.strip_prefix(": ")?;
            Some(value.to_owned())
        };
        let set = Self {
            tenant: value("tenant")?,
            database_name: value("database-name")?,
            database: Part {
                file: value("database")?,
                bytes: value("database-bytes")?.parse().ok()?,
                sha256: value("database-sha256")?,
            },
            files: Part {
                file: value("files")?,
                bytes: value("files-bytes")?.parse().ok()?,
                sha256: value("files-sha256")?,
            },
        };
        (set.text() == text).then_some(set)
    }

    /// The parts must have the set's own name but for their end, so a set never leads to another
    /// tenant's file or out of the directory.
    fn names_its_own(&self, stem: &str) -> bool {
        let end = |file: &str| {
            let rest = file.strip_prefix(stem)?.strip_prefix('.')?;
            Some(rest.to_owned())
        };
        let database = end(&self.database.file);
        database.is_some_and(|end| ["sql", "sqlite", "dump"].contains(&end.as_str()))
            && end(&self.files.file).as_deref() == Some(FILES_EXTENSION)
    }

    /// The set `name` in `dir`, and its real path.
    pub(super) fn open(dir: &Path, name: &str) -> Result<(Self, PathBuf), BackupError> {
        let real = resolve_inside(&plain_file_in(dir, name)?, dir)?;
        let facts = std::fs::metadata(&real).map_err(io_error)?;
        if !facts.is_file() || facts.len() > MAX_BYTES {
            return Err(UNREADABLE);
        }
        let mut text = String::new();
        std::fs::File::open(&real)
            .map_err(io_error)?
            .take(MAX_BYTES)
            .read_to_string(&mut text)
            .map_err(|_| UNREADABLE)?;
        let stem = name.strip_suffix(SET_EXTENSION);
        let stem = stem.and_then(|stem| stem.strip_suffix('.'));
        let set = Self::parse(&text).filter(|set| stem.is_some_and(|stem| set.names_its_own(stem)));
        Ok((set.ok_or(UNREADABLE)?, real))
    }

    /// Whether the set is this tenant's. `force` relaxes it as for the other backups.
    pub(super) fn check_owner(
        &self,
        tenant: &TenantId,
        db: &TenantDatabase,
        force: bool,
    ) -> Result<(), BackupError> {
        if force {
            return Ok(());
        }
        if self.tenant != tenant.as_str() {
            return Err(BackupError::OtherTenant {
                expected: tenant.as_str().to_owned(),
                found: format!("{:?}", self.tenant),
            });
        }
        if self.database_name != db.name.as_str() {
            return Err(BackupError::DatabaseMismatch {
                expected: db.name.as_str().to_owned(),
                found: vec![format!("{:?}", self.database_name)],
            });
        }
        Ok(())
    }

    /// The database backup must be the one the set was made with. The archive is compared by its
    /// manifest here ([`check`](super::unpack::check) compares that with its contents).
    pub(super) fn check_parts(
        &self,
        dir: &Path,
        archive: Option<&Manifest>,
        cancel: &Cancel,
    ) -> Result<(), BackupError> {
        let same =
            archive.is_some_and(|m| m.bytes == self.files.bytes && m.sha256 == self.files.sha256);
        let path = plain_file_in(dir, &self.database.file)?;
        let real = resolve_inside(&path, dir).map_err(|_| CHANGED)?;
        if !same || Part::read(&real, cancel)? != self.database {
            return Err(CHANGED);
        }
        Ok(())
    }
}

/// Joins the two finished backups under `<id>-<unix_secs>.both`.
pub(super) fn write(
    dir: &Path,
    (tenant, db): (&TenantId, &TenantDatabase),
    unix_secs: u64,
    (database, archive): (&Path, &Path),
    cancel: &Cancel,
) -> Result<PathBuf, BackupError> {
    let archived = Manifest::read(archive)?.ok_or(CHANGED)?;
    let set = BackupSet {
        tenant: tenant.as_str().to_owned(),
        database_name: db.name.as_str().to_owned(),
        database: Part::read(database, cancel)?,
        files: Part {
            file: name_of(archive),
            bytes: archived.bytes,
            sha256: archived.sha256,
        },
    };
    let path = plain_file_in(dir, &file_name(tenant, unix_secs, SET_EXTENSION))?;
    write_private(&path, &set.text())?;
    Ok(path)
}

/// The names of the two files of the set `path`, for a list of backups. `None` when it is no set, or
/// one of them is not there.
#[cfg(any(feature = "admin-console", all(test, feature = "sqlite")))]
pub(crate) fn parts_of(path: &Path) -> Option<[String; 2]> {
    let (dir, name) = (path.parent()?, path.file_name()?.to_str()?);
    let (set, _) = BackupSet::open(dir, name).ok()?;
    let parts = [set.database.file, set.files.file];
    let there = |file: &String| {
        let facts = std::fs::symlink_metadata(dir.join(file));
        facts.is_ok_and(|facts| facts.is_file())
    };
    parts.iter().all(there).then_some(parts)
}
