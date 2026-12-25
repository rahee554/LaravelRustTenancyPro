//! Which entries an archive of a tenant's files may hold.
//!
//! The same rules when it is written and when it is read, so a backup that was made can be restored:
//! a plain relative path below `files` (the rule of the tenant's own disk,
//! [`validate_relative_path`]: no `..`, no root, drive or device name, no NUL), its folder named
//! before it, no name twice, and no more entries and bytes than the [`FileLimits`]. On Windows and
//! macOS, whose file systems take `A` and `a` for one name, such a pair counts as the same name.

use std::collections::HashSet;

use super::tar::{Entry, Kind};
use crate::ops::backup::BackupError;
use crate::storage::validate_relative_path;

/// The folder every entry is in: the root of the archive.
pub(super) const ROOT: &str = "files";

const GIB: u64 = 1024 * 1024 * 1024;

/// How much one archive of files may hold, when it is written and when it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLimits {
    /// Files and folders together.
    pub entries: u64,
    /// The sum of the files' lengths.
    pub bytes: u64,
}

impl Default for FileLimits {
    /// One million entries and 100 GiB.
    fn default() -> Self {
        Self {
            entries: 1_000_000,
            bytes: 100 * GIB,
        }
    }
}

impl FileLimits {
    /// The default number of entries, and this many GiB.
    pub fn of_gib(gib: u64) -> Self {
        Self {
            bytes: gib.saturating_mul(GIB),
            ..Self::default()
        }
    }
}

/// A name fit for a message: escaped, and not longer than a line.
pub(super) fn shown(path: &str) -> String {
    let mut start: String = path.chars().take(120).collect();
    if start.len() < path.len() {
        start.push_str("...");
    }
    format!("{start:?}")
}

pub(super) fn refused(why: impl Into<String>) -> BackupError {
    BackupError::Refused(why.into())
}

/// Looks at every entry in turn.
pub(super) struct Rules {
    limits: FileLimits,
    /// Whether `A` and `a` are one name.
    fold: bool,
    folders: HashSet<String>,
    names: HashSet<String>,
    entries: u64,
    pub(super) files: u64,
    pub(super) bytes: u64,
}

impl Rules {
    pub(super) fn new(limits: FileLimits) -> Self {
        Self::with(limits, cfg!(any(windows, target_os = "macos")))
    }

    pub(super) fn with(limits: FileLimits, fold: bool) -> Self {
        Self {
            limits,
            fold,
            folders: HashSet::new(),
            names: HashSet::new(),
            entries: 0,
            files: 0,
            bytes: 0,
        }
    }

    /// The entry's path below `files`, empty for that folder itself, or why it is refused.
    pub(super) fn accept<'e>(&mut self, entry: &'e Entry) -> Result<&'e str, BackupError> {
        self.entries += 1;
        if self.entries > self.limits.entries {
            return Err(refused(format!(
                "there are more than {} files and folders, the most one backup holds",
                self.limits.entries
            )));
        }
        if self.entries == 1 {
            if entry.path != ROOT || entry.kind != Kind::Folder {
                return Err(refused(
                    "the archive does not start with the folder `files`",
                ));
            }
            self.folders.insert(String::new());
            return Ok("");
        }
        let inside = entry.path.strip_prefix(ROOT);
        let Some(path) = inside.and_then(|rest| rest.strip_prefix('/')) else {
            let name = shown(&entry.path);
            return Err(refused(format!("{name} is not in the folder `files`")));
        };
        validate_relative_path(path)
            .map_err(|why| refused(format!("the name {} is not usable: {why}", shown(path))))?;
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        if !self.folders.contains(parent) {
            let name = shown(path);
            return Err(refused(format!("the folder of {name} is not before it")));
        }
        let key = if self.fold {
            path.to_lowercase()
        } else {
            path.to_owned()
        };
        if !self.names.insert(key) {
            return Err(refused(format!(
                "{} is there twice (on this system, upper and lower case are the same name)",
                shown(path)
            )));
        }
        match entry.kind {
            Kind::Folder => drop(self.folders.insert(path.to_owned())),
            Kind::File => self.files += 1,
        }
        Ok(path)
    }

    /// Counts the contents of a file.
    pub(super) fn add(&mut self, size: u64) -> Result<(), BackupError> {
        self.bytes = self.bytes.saturating_add(size);
        if self.bytes <= self.limits.bytes {
            return Ok(());
        }
        Err(refused(format!(
            "the files are larger than {} bytes together, the most one backup holds (raise \
             TENANCY_PRO_BACKUP_FILES_MAX_GB)",
            self.limits.bytes
        )))
    }
}
