//! Puts a new `files` folder in the place of the old one.
//!
//! No system this runs on can exchange two folders in one step everywhere, so it takes two renames,
//! and the names in the tenant's folder say how far it got:
//!
//! | Name | What it is |
//! |---|---|
//! | `files` | what the application uses |
//! | `files.restoring` | the new folder while it is unpacked; never complete until it is renamed |
//! | `files.replaced` | the old folder, whole, until the restore is finished |
//! | `files.discarded` | the old folder while it is deleted |
//!
//! ```text
//! 1. files           -> files.replaced
//! 2. files.restoring -> files
//!    (a restore of both loads the database here)
//! 3. files.replaced  -> files.discarded     the restore is done
//! 4. delete files.discarded
//! ```
//!
//! After a crash between 1 and 2 there is no `files`, and [`Folder::heal`] renames the old one back:
//! when the application starts, and before every backup or restore of the files. After a crash between
//! 2 and 3 both are whole. Which one is right depends on the database, and the tenant may have
//! written new files since, so nothing is decided: the next operation refuses until the operator
//! says `--put-back`. A folder is only ever renamed whole, so none is a mix of two.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ops::backup::BackupError;
use crate::tenant::TenantId;
use crate::tenant_folder::{FILES, TenantFolders};

/// Windows refuses to rename a folder for the moment a virus scanner looks at a file in it.
const TRIES: u32 = if cfg!(windows) { 20 } else { 1 };
const PAUSE: Duration = Duration::from_millis(100);

/// The steps on the disk, so that a test can stop after any of them.
pub(super) trait Moves: Send + Sync {
    /// Whether something has this name, also a link.
    fn there(&self, path: &Path) -> std::io::Result<bool>;
    fn create(&self, path: &Path) -> std::io::Result<()>;
    /// Never replaces anything.
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()>;
    fn remove(&self, path: &Path) -> std::io::Result<()>;
}

/// The real disk.
pub(super) struct Disk;

impl Moves for Disk {
    fn there(&self, path: &Path) -> std::io::Result<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn create(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        // Unix renames onto an empty folder without a word.
        if self.there(to)? {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let mut tries = 1;
        loop {
            match std::fs::rename(from, to) {
                Ok(()) => return sync(to),
                Err(e) if tries < TRIES && e.kind() != ErrorKind::NotFound => {
                    tries += 1;
                    std::thread::sleep(PAUSE);
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn remove(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_dir_all(path)
    }
}

/// Writes the new name to disk, so that a power cut does not bring the renames back in another order.
fn sync(renamed: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(parent) = renamed.parent() {
        match std::fs::File::open(parent).and_then(|dir| dir.sync_all()) {
            Err(e) if !matches!(e.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported) => {
                return Err(e);
            }
            _ => {}
        }
    }
    let _ = renamed;
    Ok(())
}

fn io_error(e: std::io::Error) -> BackupError {
    let why = match e.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ResourceBusy => {
            " (a program may have a file in it open: stop it and try again)"
        }
        _ => "",
    };
    BackupError::Io(format!("the tenant's folder `files`: {}{why}", e.kind()))
}

/// The folder of one tenant, for the time its `files` are replaced. The caller holds the tenant's
/// lock, except for [`heal`](Self::heal).
pub(super) struct Folder<'m> {
    folder: PathBuf,
    moves: &'m dyn Moves,
}

impl Folder<'static> {
    pub(super) fn of(folders: &TenantFolders, tenant: &TenantId) -> Self {
        Self::new(folders.folder(tenant), &Disk)
    }
}

impl<'m> Folder<'m> {
    pub(super) fn new(folder: PathBuf, moves: &'m dyn Moves) -> Self {
        Self { folder, moves }
    }

    pub(super) fn path(&self) -> &Path {
        &self.folder
    }

    pub(super) fn live(&self) -> PathBuf {
        self.folder.join(FILES)
    }

    pub(super) fn staged(&self) -> PathBuf {
        self.folder.join("files.restoring")
    }

    fn kept(&self) -> PathBuf {
        self.folder.join("files.replaced")
    }

    fn discarded(&self) -> PathBuf {
        self.folder.join("files.discarded")
    }

    fn there(&self, path: &Path) -> Result<bool, BackupError> {
        self.moves.there(path).map_err(io_error)
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<(), BackupError> {
        self.moves.rename(from, to).map_err(io_error)
    }

    /// Puts the old folder back when a restore was cut off with nothing in its place. Returns whether
    /// a restore was cut off with the new folder in place, which only the operator can decide.
    ///
    /// Safe beside a running restore, which does not know of it: that one then finds `files` taken
    /// and ends with the old folder in place.
    pub(super) fn heal(&self) -> Result<bool, BackupError> {
        if !self.there(&self.kept())? {
            return Ok(false);
        }
        if self.there(&self.live())? {
            return Ok(true);
        }
        self.rename(&self.kept(), &self.live()).map(|()| false)
    }

    /// Removes what an earlier run left behind and nobody needs.
    pub(super) fn clear(&self) -> Result<(), BackupError> {
        for path in [self.staged(), self.discarded()] {
            if self.there(&path)? {
                self.moves.remove(&path).map_err(io_error)?;
            }
        }
        Ok(())
    }

    /// Steps 1 and 2. When it fails, the old folder is in place, or [`heal`](Self::heal) puts it there.
    pub(super) fn put_in_place(&self) -> Result<(), BackupError> {
        let (live, kept) = (self.live(), self.kept());
        if !self.there(&live)? {
            // A tenant without files: with an empty folder every state has the same names.
            self.moves.create(&live).map_err(io_error)?;
        }
        self.rename(&live, &kept)?;
        self.rename(&self.staged(), &live).inspect_err(|_| {
            let _ = self.rename(&kept, &live);
        })
    }

    /// Back to the old folder: from after step 2, and from any state in which it is still kept.
    pub(super) fn undo(&self) -> Result<(), BackupError> {
        let (live, staged) = (self.live(), self.staged());
        if self.there(&live)? {
            if self.there(&staged)? {
                self.moves.remove(&staged).map_err(io_error)?;
            }
            self.rename(&live, &staged)?;
        }
        self.rename(&self.kept(), &live)?;
        let _ = self.moves.remove(&staged); // `clear` removes it before the next restore
        Ok(())
    }

    /// Steps 3 and 4. An error means step 3 did not happen; `Some` that the old folder is only partly
    /// deleted.
    pub(super) fn commit(&self) -> Result<Option<String>, BackupError> {
        let discarded = self.discarded();
        self.rename(&self.kept(), &discarded)?;
        Ok(self.moves.remove(&discarded).err().map(|e| {
            format!(
                "the replaced files could not all be deleted ({}); the next restore tries again, or \
                 delete `files.discarded` in the tenant's folder yourself",
                e.kind()
            )
        }))
    }
}

/// Puts back every `files` folder that a crash left without a name, for all tenants. Returns the
/// tenants for which that failed.
pub(crate) fn heal_all(folders: &TenantFolders) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folders.base()) else {
        return Vec::new(); // no tenant has a folder yet
    };
    entries
        .filter_map(|entry| TenantId::new(entry.ok()?.file_name().to_str()?).ok())
        .filter(|tenant| Folder::of(folders, tenant).heal().is_err())
        .map(|tenant| tenant.as_str().to_owned())
        .collect()
}
