//! Checks an archive of a tenant's files, and unpacks a checked one into a new folder.
//!
//! The archive is read twice through one open file. The first time nothing is written: the checksum
//! and length of its manifest, every header and every name must be right. The second time it is
//! unpacked, and must be the same bytes again. A file is only ever created, never opened when its
//! name is taken, and through the handle of the new folder, so nothing is written outside it.

use std::fs::File;
use std::io::{BufReader, Seek as _, Write as _};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};

use super::names::{FileLimits, Rules, refused, shown};
use super::tar::{self, CHUNK, Entry, Kind, Visit};
use crate::ops::backup::BackupError;
use crate::ops::backup::files::Opened;
use crate::ops::backup::offload::Cancel;

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(format!("unpacking the files: {}", e.kind()))
}

/// What an archive that passed every check holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Checked {
    pub(super) files: u64,
    pub(super) bytes: u64,
    sha256: String,
}

struct Looking {
    rules: Rules,
}

impl Visit for Looking {
    fn entry(&mut self, entry: &Entry) -> Result<(), BackupError> {
        self.rules.accept(entry)?;
        self.rules.add(entry.size)
    }
    fn data(&mut self, _: &[u8]) -> Result<(), BackupError> {
        Ok(())
    }
    fn file_done(&mut self) -> Result<(), BackupError> {
        Ok(())
    }
}

/// Reads the whole archive and compares it with its manifest. Writes nothing.
pub(super) fn check(
    opened: &mut Opened,
    limits: FileLimits,
    cancel: &Cancel,
) -> Result<Checked, BackupError> {
    let mut looking = Looking {
        rules: Rules::new(limits),
    };
    let sha256 = check_with(opened, &mut looking, cancel)?;
    Ok(Checked {
        files: looking.rules.files,
        bytes: looking.rules.bytes,
        sha256,
    })
}

/// [`check`] with another look at the entries. Returns the checksum.
pub(super) fn check_with(
    opened: &mut Opened,
    visit: &mut impl Visit,
    cancel: &Cancel,
) -> Result<String, BackupError> {
    // `--force` never stands in for it: it is what tells an archive from a damaged one.
    let Some((bytes, sha256)) = opened
        .manifest
        .as_ref()
        .map(|manifest| (manifest.bytes, manifest.sha256.clone()))
    else {
        return Err(BackupError::DamagedBackup(
            "an archive of files needs its manifest beside it",
        ));
    };
    opened.file.rewind().map_err(io_error)?;
    let mut from = BufReader::with_capacity(CHUNK, &mut opened.file);
    let found = tar::read(&mut from, cancel, visit)?;
    if found != (bytes, sha256.clone()) {
        return Err(BackupError::DamagedBackup(
            "it is not the file its manifest describes (cut short, changed or damaged)",
        ));
    }
    Ok(sha256)
}

struct Unpacking {
    rules: Rules,
    root: Dir,
    /// The file being written, its mode and its time.
    current: Option<(File, u32, u64)>,
    /// Every folder and its mode: set last, because a folder may be read-only.
    folders: Vec<(String, u32)>,
}

impl Visit for Unpacking {
    fn entry(&mut self, entry: &Entry) -> Result<(), BackupError> {
        let path = self.rules.accept(entry)?;
        self.rules.add(entry.size)?;
        // The system has the last word about two names that it takes for one.
        let failed = |e: std::io::Error| {
            let (name, kind) = (shown(path), e.kind());
            refused(format!("{name} cannot be unpacked here ({kind})"))
        };
        match entry.kind {
            Kind::Folder => {
                if !path.is_empty() {
                    self.root.create_dir(path).map_err(failed)?;
                }
                self.folders.push((path.to_owned(), entry.mode));
            }
            Kind::File => {
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                let file = self.root.open_with(path, &options).map_err(failed)?;
                self.current = Some((file.into_std(), entry.mode, entry.mtime));
            }
        }
        Ok(())
    }

    fn data(&mut self, bytes: &[u8]) -> Result<(), BackupError> {
        match &mut self.current {
            Some((file, ..)) => file.write_all(bytes).map_err(io_error),
            None => Ok(()),
        }
    }

    fn file_done(&mut self) -> Result<(), BackupError> {
        let Some((file, mode, mtime)) = self.current.take() else {
            return Ok(());
        };
        file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
            .map_err(io_error)?;
        set_mode(&file, mode).map_err(io_error)?;
        file.sync_all().map_err(io_error)
    }
}

/// The permission bits only: never set-user-id, and the owner is whoever runs the restore.
#[cfg(unix)]
fn set_mode(file: &File, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))
}

/// Windows: what is made takes the rights of the tenant's folder.
#[cfg(not(unix))]
fn set_mode(_: &File, _: u32) -> std::io::Result<()> {
    Ok(())
}

/// Sets a folder's mode and writes its names to disk. Its owner can always use it, or it could not be
/// replaced again.
#[cfg(unix)]
fn finish_folder(root: &Dir, path: &str, mode: u32) -> std::io::Result<()> {
    let at = if path.is_empty() { "." } else { path };
    let folder = root.open_dir(at)?.into_std_file();
    set_mode(&folder, mode | 0o700)?;
    folder.sync_all()
}

#[cfg(not(unix))]
fn finish_folder(_: &Dir, _: &str, _: u32) -> std::io::Result<()> {
    Ok(())
}

/// Unpacks the archive that gave `checked` into the new folder `into`. When it fails, that folder is
/// removed again as far as possible.
pub(super) fn unpack(
    opened: &mut Opened,
    checked: &Checked,
    into: &Path,
    limits: FileLimits,
    cancel: &Cancel,
) -> Result<(), BackupError> {
    std::fs::create_dir(into).map_err(io_error)?;
    let done = fill(opened, checked, into, limits, cancel);
    if done.is_err() {
        let _ = std::fs::remove_dir_all(into); // the next restore tries again
    }
    done
}

fn fill(
    opened: &mut Opened,
    checked: &Checked,
    into: &Path,
    limits: FileLimits,
    cancel: &Cancel,
) -> Result<(), BackupError> {
    let mut unpacking = Unpacking {
        rules: Rules::new(limits),
        root: Dir::open_ambient_dir(into, ambient_authority()).map_err(io_error)?,
        current: None,
        folders: Vec::new(),
    };
    opened.file.rewind().map_err(io_error)?;
    let mut from = BufReader::with_capacity(CHUNK, &mut opened.file);
    let (_, sha256) = tar::read(&mut from, cancel, &mut unpacking)?;
    if sha256 != checked.sha256 {
        return Err(BackupError::UnsafePath(
            "the backup changed while it was checked",
        ));
    }
    for (path, mode) in unpacking.folders.iter().rev() {
        finish_folder(&unpacking.root, path, *mode).map_err(io_error)?;
    }
    Ok(())
}
