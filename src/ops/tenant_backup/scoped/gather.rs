//! Writes a tenant's `files/` folder into an archive.
//!
//! The folder is opened once and everything is read through that handle ([`cap_std`]), so no name in
//! it, and no link put there while it is read, leads out of it. Links and junctions are left out and
//! counted, and so are pipes, sockets and devices. A file with a second name (a hard link) is refused:
//! its contents may belong to something else on the disk.
//!
//! The tenant may be in use. A file is written from one open handle and compared with its length and
//! time of change afterwards; one that changed is read again, and one that keeps changing ends the
//! backup. The files are not of one moment together: when anything differs after the last file, the
//! report says so. A suspended tenant, or one in maintenance, has no such difference.

use std::fs::File;
use std::io::{BufWriter, ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cap_std::ambient_authority;
use cap_std::fs::Dir;

use super::names::{FileLimits, ROOT, Rules, refused, shown};
use super::tar::{CHUNK, END, Entry, Kind, padding};
use crate::ops::backup::BackupError;
use crate::ops::backup::offload::Cancel;

pub(super) mod listing;
use listing::{folder_mode, list};

const TRIES: u32 = 3;
const PAUSE: Duration = Duration::from_millis(150);

fn io_error(e: std::io::Error) -> BackupError {
    BackupError::Io(format!("tenant files: {}", e.kind()))
}

/// What went into an archive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Gathered {
    pub(super) files: u64,
    pub(super) bytes: u64,
    /// Links, pipes, sockets and devices that were left out.
    pub(super) skipped: u64,
    /// Whether something differed after the last file was read.
    pub(super) moved: bool,
}

/// The metadata of `path`, not of what it links to; `None` when nothing is there.
fn look(path: &Path) -> Result<Option<std::fs::Metadata>, BackupError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(e)),
    }
}

/// Refuses a tenant folder, or a `files` folder in it, that is a link or no folder. Says whether
/// `files` is there.
pub(super) fn check_plain(folder: &Path, files: &Path) -> Result<bool, BackupError> {
    for path in [folder, files] {
        match look(path)? {
            None => return Ok(false),
            Some(found) if !found.is_dir() => {
                return Err(BackupError::UnsafePath(
                    "the tenant's folder, or the folder `files` in it, is a link or no folder",
                ));
            }
            Some(_) => {}
        }
    }
    Ok(true)
}

fn seconds(at: std::io::Result<SystemTime>) -> u64 {
    at.ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs())
}

#[cfg(unix)]
fn file_mode(metadata: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn file_mode(_: &std::fs::Metadata) -> u32 {
    0o644
}

/// How many names the open file has.
#[cfg(unix)]
fn names_of(_: &File, metadata: &std::fs::Metadata) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt as _;
    Ok(metadata.nlink())
}

#[cfg(windows)]
fn names_of(file: &File, _: &std::fs::Metadata) -> std::io::Result<u64> {
    Ok(winapi_util::file::information(file)?.number_of_links())
}

/// Not known here, so nothing is archived.
#[cfg(not(any(unix, windows)))]
fn names_of(_: &File, _: &std::fs::Metadata) -> std::io::Result<u64> {
    Err(ErrorKind::Unsupported.into())
}

enum Copied {
    Whole(u64),
    Gone,
    Changed,
}

struct Writer<'f> {
    out: BufWriter<&'f mut File>,
    /// The length of what is complete.
    at: u64,
}

impl Writer<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), BackupError> {
        let failed = |e: std::io::Error| BackupError::Io(e.kind().to_string());
        self.out.write_all(bytes).map_err(failed)
    }

    fn entry(&mut self, entry: &Entry) -> Result<u64, BackupError> {
        let blocks = entry.blocks();
        self.write(&blocks)?;
        Ok(blocks.len() as u64)
    }

    /// Takes everything after the last complete entry out again.
    fn back(&mut self) -> Result<(), BackupError> {
        let failed = |e: std::io::Error| BackupError::Io(e.kind().to_string());
        self.out.seek(SeekFrom::Start(self.at)).map_err(failed)?;
        self.out.get_ref().set_len(self.at).map_err(failed)
    }

    fn file(&mut self, root: &Dir, path: &str, cancel: &Cancel) -> Result<Copied, BackupError> {
        let mut from = match root.open(path) {
            Ok(file) => file.into_std(),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Copied::Gone),
            Err(e) => {
                let (name, kind) = (shown(path), e.kind());
                return Err(refused(format!("the file {name} cannot be read ({kind})")));
            }
        };
        let before = from.metadata().map_err(io_error)?;
        if !before.is_file() {
            return Ok(Copied::Changed);
        }
        if names_of(&from, &before).map_err(io_error)? > 1 {
            return Err(refused(format!(
                "the file {} has a second name on this disk (a hard link), so it may not be the \
                 tenant's own; put a copy in its place",
                shown(path)
            )));
        }
        let size = before.len();
        let mut written = self.entry(&Entry {
            path: format!("{ROOT}/{path}"),
            kind: Kind::File,
            size,
            mode: file_mode(&before),
            mtime: seconds(before.modified()),
        })?;
        let mut chunk = vec![0u8; CHUNK.min(usize::try_from(size).unwrap_or(CHUNK).max(1))];
        let mut left = size;
        loop {
            cancel.check()?;
            let n = match from.read(&mut chunk) {
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error(e)),
            };
            if n == 0 {
                break;
            }
            if n as u64 > left {
                return Ok(Copied::Changed); // it grew
            }
            self.write(&chunk[..n])?;
            left -= n as u64;
        }
        let after = from.metadata().map_err(io_error)?;
        let same = after.len() == size && after.modified().ok() == before.modified().ok();
        if left > 0 || !same {
            return Ok(Copied::Changed);
        }
        self.write(padding(size))?;
        written += size + padding(size).len() as u64;
        self.at += written;
        Ok(Copied::Whole(size))
    }
}

/// Writes the folder `files` of the tenant folder `folder` into the empty file `into`. A folder that
/// is not there is one without files.
pub(super) fn gather(
    folder: &Path,
    files: &Path,
    into: &mut File,
    limits: FileLimits,
    cancel: &Cancel,
) -> Result<Gathered, BackupError> {
    let root = match check_plain(folder, files)? {
        true => Some(Dir::open_ambient_dir(files, ambient_authority()).map_err(io_error)?),
        false => None,
    };
    let mut rules = Rules::new(limits);
    let mut writer = Writer {
        out: BufWriter::with_capacity(CHUNK, into),
        at: 0,
    };
    let mode = match &root {
        Some(root) => folder_mode(&root.dir_metadata().map_err(io_error)?),
        None => 0o755,
    };
    let top = Entry {
        path: ROOT.to_owned(),
        kind: Kind::Folder,
        size: 0,
        mode,
        mtime: 0,
    };
    rules.accept(&top)?;
    writer.at += writer.entry(&top)?;
    let mut out = Gathered::default();
    if let Some(root) = &root {
        let first = list(root, limits, cancel)?;
        for found in &first.found {
            let entry = Entry {
                path: format!("{ROOT}/{}", found.path),
                kind: found.kind,
                size: 0,
                mode: found.mode,
                mtime: 0,
            };
            rules.accept(&entry)?;
            if found.kind == Kind::Folder {
                writer.at += writer.entry(&entry)?;
                continue;
            }
            // Before it is read: a file far above the limit is not copied first.
            rules.add(found.size)?;
            rules.bytes -= found.size;
            match copy(&mut writer, root, &found.path, cancel)? {
                Some(size) => {
                    rules.add(size)?;
                    out.files += 1;
                }
                None => out.moved = true,
            }
        }
        out.skipped = first.skipped;
        out.moved |= list(root, limits, cancel)? != first;
    }
    writer.write(&END)?;
    writer
        .out
        .flush()
        .map_err(|e| BackupError::Io(e.kind().to_string()))?;
    out.bytes = rules.bytes;
    Ok(out)
}

/// The length of the file, or `None` when it is gone.
fn copy(
    writer: &mut Writer<'_>,
    root: &Dir,
    path: &str,
    cancel: &Cancel,
) -> Result<Option<u64>, BackupError> {
    for _ in 0..TRIES {
        match writer.file(root, path, cancel)? {
            Copied::Whole(size) => return Ok(Some(size)),
            Copied::Gone => return Ok(None),
            Copied::Changed => {
                writer.back()?;
                std::thread::sleep(PAUSE);
            }
        }
    }
    Err(refused(format!(
        "the file {} changed each time it was read; suspend the tenant or turn its maintenance on, \
         then back it up again",
        shown(path)
    )))
}
