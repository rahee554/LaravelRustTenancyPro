//! What is in a tenant's `files` folder at one moment.

use std::io::ErrorKind;
use std::time::SystemTime;

use cap_std::fs::{Dir, Metadata};

use super::io_error;
use crate::ops::backup::BackupError;
use crate::ops::backup::offload::Cancel;
use crate::ops::tenant_backup::scoped::names::{FileLimits, refused, shown};
use crate::ops::tenant_backup::scoped::tar::Kind;

/// The start of the names the framework's disk uses for a file that is still being written.
const UNFINISHED: &str = ".laravel-storage-";

#[cfg(unix)]
pub(super) fn folder_mode(metadata: &Metadata) -> u32 {
    use cap_std::fs::MetadataExt as _;
    metadata.mode() & 0o777
}

#[cfg(not(unix))]
pub(super) fn folder_mode(_: &Metadata) -> u32 {
    0o755
}

/// One thing in the folder, as it was when it was listed.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::ops::tenant_backup::scoped) struct Found {
    pub(in crate::ops::tenant_backup::scoped) path: String,
    pub(in crate::ops::tenant_backup::scoped) kind: Kind,
    pub(in crate::ops::tenant_backup::scoped) mode: u32,
    pub(in crate::ops::tenant_backup::scoped) size: u64,
    pub(in crate::ops::tenant_backup::scoped) modified: Option<SystemTime>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::ops::tenant_backup::scoped) struct Listing {
    pub(in crate::ops::tenant_backup::scoped) found: Vec<Found>,
    pub(in crate::ops::tenant_backup::scoped) skipped: u64,
}

/// Everything below `root`, a folder always before what is in it.
pub(in crate::ops::tenant_backup::scoped) fn list(
    root: &Dir,
    limits: FileLimits,
    cancel: &Cancel,
) -> Result<Listing, BackupError> {
    let mut out = Listing::default();
    let mut pending = vec![String::new()];
    while let Some(folder) = pending.pop() {
        cancel.check()?;
        let at = if folder.is_empty() { "." } else { &folder };
        let entries = match root.read_dir(at) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(io_error(e)),
        };
        for entry in entries {
            let name = entry.map_err(io_error)?.file_name();
            let Some(name) = name.to_str() else {
                let name = shown(&name.to_string_lossy());
                return Err(refused(format!("the file name {name} is not valid text")));
            };
            if name.starts_with(UNFINISHED) {
                continue;
            }
            let path = if folder.is_empty() {
                name.to_owned()
            } else {
                format!("{folder}/{name}")
            };
            let facts = match root.symlink_metadata(&path) {
                Ok(facts) => facts,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(io_error(e)),
            };
            let (kind, size) = if facts.is_symlink() {
                out.skipped += 1;
                continue;
            } else if facts.is_dir() {
                pending.push(path.clone());
                (Kind::Folder, 0)
            } else if facts.is_file() {
                (Kind::File, facts.len())
            } else {
                out.skipped += 1;
                continue;
            };
            out.found.push(Found {
                path,
                kind,
                mode: folder_mode(&facts),
                size,
                // A folder's time changes with what is in it, which is compared by itself.
                modified: (kind == Kind::File)
                    .then(|| facts.modified().ok().map(|at| at.into_std()))
                    .flatten(),
            });
            // One more than is allowed is enough for the refusal, however many there are.
            if out.found.len() as u64 > limits.entries {
                return Ok(out);
            }
        }
    }
    out.found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
