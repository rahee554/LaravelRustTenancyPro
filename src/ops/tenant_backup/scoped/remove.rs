//! The folder of a tenant that was dropped.
//!
//! It goes only when the backup made right before holds the tenant's files: the archive is read
//! through once more and compared with the folder as it is now. `files` and `database` go. `backups`
//! stays: it holds that backup, unless `TENANCY_PRO_BACKUP_DIR` names another place, and the older ones.
//! So does anything this package did not put there. A folder that is empty then goes too.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cap_std::ambient_authority;
use cap_std::fs::Dir;

use super::gather::{check_plain, listing};
use super::names::{FileLimits, ROOT, Rules, refused};
use super::set::BackupSet;
use super::tar::{Entry, Kind, Visit};
use super::unpack::check_with;
use super::{ScopedBackupReport, ScopedBackups};
use crate::ops::backup::files::Opened;
use crate::ops::backup::offload::{Cancel, offload};
use crate::ops::backup::{BackupError, OperationLock};
use crate::tenant::TenantId;
use crate::tenant_folder::{BACKUPS, DATABASE, FILES};

/// Path to kind and length.
type Contents = BTreeMap<String, (bool, u64)>;

/// Collects what is in an archive.
struct Collect {
    rules: Rules,
    found: Contents,
}

impl Visit for Collect {
    fn entry(&mut self, entry: &Entry) -> Result<(), BackupError> {
        let path = self.rules.accept(entry)?;
        self.rules.add(entry.size)?;
        if !path.is_empty() {
            let what = (entry.kind == Kind::File, entry.size);
            self.found.insert(path.to_owned(), what);
        }
        Ok(())
    }
    fn data(&mut self, _: &[u8]) -> Result<(), BackupError> {
        Ok(())
    }
    fn file_done(&mut self) -> Result<(), BackupError> {
        Ok(())
    }
}

/// What is in the folder now, and whether links are in it.
fn present(
    folder: &Path,
    files: &Path,
    limits: FileLimits,
    cancel: &Cancel,
) -> Result<(Contents, bool), BackupError> {
    if !check_plain(folder, files)? {
        return Ok((Contents::new(), false));
    }
    let failed = |e: std::io::Error| BackupError::Io(format!("{ROOT}: {}", e.kind()));
    let root = Dir::open_ambient_dir(files, ambient_authority()).map_err(failed)?;
    let all = listing::list(&root, limits, cancel)?;
    let found = all.found.into_iter();
    let found = found.map(|one| (one.path, (one.kind == Kind::File, one.size)));
    Ok((found.collect(), all.skipped > 0))
}

/// Removes what this package puts into a tenant's folder, except the backups. A link is removed
/// itself, never what it leads to.
fn remove(folder: &Path) -> std::io::Result<()> {
    for name in [FILES, "files.restoring", "files.discarded", DATABASE] {
        let path = folder.join(name);
        let kind = match std::fs::symlink_metadata(&path) {
            Ok(facts) => facts.file_type(),
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if kind.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            // Windows removes a link to a folder as a folder.
            std::fs::remove_file(&path).or_else(|err| match kind.is_symlink() {
                true => std::fs::remove_dir(&path),
                false => Err(err),
            })?;
        }
    }
    Ok(())
}

/// Whether `dir` is in one of the folders that go.
fn would_go(dir: &Path, folder: &Path) -> bool {
    match (dir.canonicalize(), folder.canonicalize()) {
        (Ok(dir), Ok(folder)) => {
            dir.starts_with(&folder) && !dir.starts_with(folder.join(BACKUPS)) && dir != folder
        }
        _ => false,
    }
}

impl ScopedBackups<'_> {
    /// Removes the folder of tenant `id`, which was just dropped, when `saved`, the backup of both made
    /// right before, holds all its files. The caller still has the tenant's lock. Returns what was
    /// done, for the report.
    ///
    /// # Errors
    ///
    /// [`BackupError`]: why the folder stays, or that only part of it could be removed.
    pub(in crate::ops::tenant_backup) async fn remove_folder(
        &self,
        id: &TenantId,
        saved: &ScopedBackupReport,
        lock: Arc<OperationLock>,
    ) -> Result<&'static str, BackupError> {
        let folder = self.folder(id)?;
        let dir = self.database.location.dir_for(id)?;
        let limits = self.limits;
        let name = |path: &Option<PathBuf>| {
            let name = path.as_ref().and_then(|path| path.file_name());
            name.and_then(|name| name.to_str()).map(str::to_owned)
        };
        let (Some(set), Some(archive)) = (name(&Some(saved.file.clone())), name(&saved.files_file))
        else {
            return Err(refused("the backup does not hold its files"));
        };
        let tenant = id.clone();
        offload(None, std::time::Duration::MAX, move |cancel| {
            let _held = lock;
            let (set, _) = BackupSet::open(&dir, &set)?;
            let mut opened = Opened::open(&dir, &archive)?;
            if set.tenant != tenant.as_str() {
                return Err(refused("the backup is of another tenant"));
            }
            set.check_parts(&dir, opened.manifest.as_ref(), cancel)?;
            let mut kept = Collect {
                rules: Rules::new(limits),
                found: Contents::new(),
            };
            check_with(&mut opened, &mut kept, cancel)?;
            let (now, links) = present(folder.path(), &folder.live(), limits, cancel)?;
            if links {
                return Err(refused(
                    "there are links in its files, which no backup holds",
                ));
            }
            if now != kept.found {
                return Err(refused("its files are not the ones in the backup"));
            }
            match std::fs::symlink_metadata(folder.path()) {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok("it had no folder"),
                Ok(facts) if facts.is_dir() => {}
                _ => return Err(refused("it is a link or no folder")),
            }
            if would_go(&dir, folder.path()) {
                return Err(refused("the backup is in it"));
            }
            remove(folder.path()).map_err(|e| {
                BackupError::Io(format!("part of it could not be removed ({})", e.kind()))
            })?;
            // Only works on an empty folder: with backups, or something of the operator, it stays.
            Ok(match std::fs::remove_dir(folder.path()) {
                Ok(()) => "the tenant's folder was removed",
                Err(_) => "the tenant's files were removed; its backups stay in its folder",
            })
        })
        .await
    }
}
