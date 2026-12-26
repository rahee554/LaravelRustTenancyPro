//! Reading a folder of files and making another one hold the same.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use sha2::{Digest as _, Sha256};

use super::Size;
use crate::moves::error::{MoveError, MoveResult};
use crate::ops::backup::StopFlag;
use crate::transfer::TransferError;

/// How often files that keep changing are copied again.
const ROUNDS: usize = 5;

/// The kind only: the text of an I/O error may name a path.
pub(super) fn failed(what: &'static str) -> impl Fn(std::io::Error) -> MoveError {
    move |error| MoveError::failed(format!("{what} failed ({:?})", error.kind()))
}

const READING: &str = "reading the stored files";
pub(super) const WRITING: &str = "writing the copied files";

/// What is at `path` itself, not what it links to.
pub(super) fn at(path: &Path) -> MoveResult<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed(READING)(e)),
    }
}

/// Whether the folder is there. A link in its place is refused.
pub(super) fn folder(path: &Path) -> MoveResult<bool> {
    match at(path)? {
        None => Ok(false),
        Some(found) if found.is_dir() => Ok(true),
        Some(_) => Err(MoveError::refused(
            "a tenant's folder, or the folder `files` in it, is a link or no folder",
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    length: u64,
    changed: Option<SystemTime>,
}

fn stamp(found: &Metadata) -> Stamp {
    Stamp {
        length: found.len(),
        changed: found.modified().ok(),
    }
}

/// Everything in a folder, by its path in it. `None` is a folder.
pub(super) type Listing = BTreeMap<PathBuf, Option<Stamp>>;

pub(super) fn list(root: &Path, stop: &StopFlag) -> MoveResult<Listing> {
    let mut out = Listing::new();
    if !folder(root)? {
        return Ok(out);
    }
    let mut left = vec![PathBuf::new()];
    while let Some(inside) = left.pop() {
        going_on(stop)?;
        let entries = match fs::read_dir(root.join(&inside)) {
            Ok(entries) => entries,
            // Removed since its name was read.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(READING)(e)),
        };
        for entry in entries {
            let path = inside.join(entry.map_err(failed(READING))?.file_name());
            match at(&root.join(&path))? {
                None => {}
                Some(found) if found.is_dir() => {
                    left.push(path.clone());
                    out.insert(path, None);
                }
                Some(found) if found.is_file() => {
                    out.insert(path, Some(stamp(&found)));
                }
                Some(_) => {
                    return Err(MoveError::refused(format!(
                        "the stored file {path:?} is a link or no plain file; remove it, or copy \
                         without --with-files"
                    )));
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn size(listing: &Listing) -> Size {
    let files = listing.values().flatten();
    files.fold(Size::default(), |sum, stamp| Size {
        files: sum.files + 1,
        bytes: sum.bytes.saturating_add(stamp.length),
    })
}

fn going_on(stop: &StopFlag) -> MoveResult {
    if stop.is_stopped() {
        return Err(TransferError::Stopped.into());
    }
    Ok(())
}

/// The digest of what `from` has left; every piece also goes to `into`.
fn digest(
    from: &mut File,
    stop: &StopFlag,
    mut into: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> MoveResult<[u8; 32]> {
    let (mut hash, mut piece) = (Sha256::new(), vec![0; 256 * 1024]);
    loop {
        going_on(stop)?;
        let length = from.read(&mut piece).map_err(failed(READING))?;
        if length == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&piece[..length]);
        into(&piece[..length]).map_err(failed(WRITING))?;
    }
}

/// Copies one file and reads the copy back. A file that is gone is left out.
fn copy_one(from: &Path, to: &Path, stop: &StopFlag) -> MoveResult {
    remove_file(to)?;
    let mut source = match File::open(from) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(failed(READING)(e)),
    };
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(failed(WRITING))?;
    let read = digest(&mut source, stop, |piece| target.write_all(piece))?;
    target.sync_all().map_err(failed(WRITING))?;
    drop(target);
    let mut again = File::open(to).map_err(failed(WRITING))?;
    if digest(&mut again, stop, |_| Ok(()))? != read {
        return Err(MoveError::failed("a copied file is not what was written"));
    }
    Ok(())
}

fn remove_file(path: &Path) -> MoveResult {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(failed(WRITING)(e)),
        _ => Ok(()),
    }
}

/// Makes `to` hold what `from` holds.
pub(super) fn mirror(from: &Path, to: &Path, stop: &StopFlag) -> MoveResult<Size> {
    let mut copied = Listing::new();
    for _ in 0..=ROUNDS {
        let now = list(from, stop)?;
        if now == copied {
            // What counts is what is there, not what was meant to be.
            let there = list(to, stop)?;
            let same = there.keys().eq(now.keys()) && size(&there) == size(&now);
            return if same {
                Ok(size(&now))
            } else {
                Err(MoveError::failed("the copied files are not all there"))
            };
        }
        // Names that are gone, or changed between file and folder: the longest paths first.
        for (path, old) in copied.iter().rev() {
            let stays = now.get(path).is_some_and(|n| n.is_some() == old.is_some());
            match (stays, old) {
                (true, _) => {}
                (false, Some(_)) => remove_file(&to.join(path))?,
                (false, None) => fs::remove_dir(to.join(path)).map_err(failed(WRITING))?,
            }
        }
        for (path, found) in &now {
            match (found, copied.get(path)) {
                (None, Some(None)) => {}
                (None, _) => fs::create_dir(to.join(path)).map_err(failed(WRITING))?,
                (Some(stamp), Some(Some(old))) if stamp == old => {}
                (Some(_), _) => copy_one(&from.join(path), &to.join(path), stop)?,
            }
        }
        copied = now;
    }
    Err(MoveError::refused(
        "the original's stored files keep changing; put it into maintenance, or try again later",
    ))
}
