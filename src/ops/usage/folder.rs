//! The size of a folder on local disk. Links and junctions are never followed: on Windows
//! `symlink_metadata` reports a junction as a link, not as a folder.

use std::fs::Metadata;
use std::io::{self, ErrorKind};
use std::path::Path;

use crate::ops::backup::BackupLocation;
use crate::tenant::TenantId;
use crate::tenant_folder::TenantFolders;

/// The regular files of a folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FolderUsage {
    /// How many.
    pub files: u64,
    /// The sum of their lengths (not the space they take on disk).
    pub bytes: u64,
}

impl FolderUsage {
    fn add(&mut self, metadata: &Metadata) {
        self.files = self.files.saturating_add(1);
        self.bytes = self.bytes.saturating_add(metadata.len());
    }
}

/// `None` when nothing is at `path`. Does not follow a link.
fn look(path: &Path) -> io::Result<Option<Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn not_a_folder() -> io::Error {
    io::Error::new(ErrorKind::NotADirectory, "a link or not a folder")
}

/// Every regular file under `root`, however deep. A missing `root` is empty. A link found inside
/// is left out; a `root` that is itself a link is an error.
///
/// # Errors
///
/// The first I/O error other than a file that went away during the walk.
pub fn folder_usage(root: &Path) -> io::Result<FolderUsage> {
    let mut total = FolderUsage::default();
    match look(root)? {
        None => return Ok(total),
        Some(m) if !m.is_dir() => return Err(not_a_folder()),
        Some(_) => {}
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let path = entry?.path();
            match look(&path)? {
                Some(m) if m.is_dir() => pending.push(path),
                Some(m) if m.is_file() => total.add(&m),
                _ => {}
            }
        }
    }
    Ok(total)
}

/// Whether `name` is a file of a backup of `tenant`: `<id>-<unix seconds>.<anything>`. The seconds
/// are digits only, so the backups of tenant `a-1` are not counted for tenant `a`.
fn is_backup_of(name: &str, tenant: &TenantId) -> bool {
    name.strip_prefix(tenant.as_str())
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(secs, _)| !secs.is_empty() && secs.bytes().all(|b| b.is_ascii_digit()))
}

/// The backups of `tenant` in a directory that all tenants share
/// (`TENANCY_PRO_BACKUP_DIR`): the plain files named after it. The directory is the operator's
/// own setting, so it may be reached through a link.
///
/// # Errors
///
/// The directory cannot be read.
pub fn backup_files(dir: &Path, tenant: &TenantId) -> io::Result<FolderUsage> {
    let mut total = FolderUsage::default();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| is_backup_of(name, tenant))
        {
            continue;
        }
        if let Some(m) = look(&entry.path())?.filter(Metadata::is_file) {
            total.add(&m);
        }
    }
    Ok(total)
}

/// Fixed text and the error kind only: no path.
fn unreadable(what: &str, e: &io::Error) -> String {
    format!("the {what} folder cannot be read ({:?})", e.kind())
}

/// A folder inside the tenant's own folder, which must not be a link either.
fn inside_tenant(
    folders: &TenantFolders,
    id: &TenantId,
    folder: &Path,
    what: &str,
) -> Result<FolderUsage, String> {
    match look(&folders.folder(id)).map_err(|e| unreadable("tenant", &e))? {
        Some(m) if !m.is_dir() => Err(unreadable("tenant", &not_a_folder())),
        _ => folder_usage(folder).map_err(|e| unreadable(what, &e)),
    }
}

pub(super) fn tenant_files(
    folders: Option<&TenantFolders>,
    id: &TenantId,
) -> Result<FolderUsage, String> {
    let folders = folders.ok_or_else(|| "no tenant folders are registered".to_owned())?;
    inside_tenant(folders, id, &folders.files(id), "files")
}

pub(super) fn tenant_backups(
    location: &BackupLocation,
    id: &TenantId,
) -> Result<FolderUsage, String> {
    match location {
        BackupLocation::Directory(dir) => {
            backup_files(dir, id).map_err(|e| unreadable("backup", &e))
        }
        BackupLocation::TenantFolders(folders) => {
            inside_tenant(folders, id, &folders.backups(id), "backup")
        }
    }
}
