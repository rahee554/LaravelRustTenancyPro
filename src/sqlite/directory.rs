//! The directory that holds every tenant SQLite file, pinned to its canonical location.
//!
//! Adapted from laravel-rust-tenancy (MIT), references/laravel-rust-tenancy/src/database/sqlite.rs

use std::fmt;
use std::path::{Path, PathBuf};

use super::SqliteError;
use crate::tenant::TenantId;
use crate::tenant_folder::{DATABASE, TenantFolders};

/// How tenant files are laid out inside the directory.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    /// `<directory>/<tenant id>/database/<name>.sqlite`.
    TenantFolders,
    /// `<directory>/<name>.sqlite`.
    Flat,
}

/// A canonical, existing directory. Every [`TenantFile`](super::TenantFile) lives inside it: in the
/// tenant's own folder ([`new`](Self::new)), or all of them side by side ([`flat`](Self::flat)).
///
/// `Debug` prints no path, so a configured location can't reach a log through this type.
pub struct SqliteDirectory {
    configured: PathBuf,
    canonical: PathBuf,
    layout: Layout,
    /// What two engines compare: the canonical directory, with the layout in it.
    identity: PathBuf,
}

impl SqliteDirectory {
    /// The default layout: `tenants` is the parent of the tenant folders (`storage/tenants`), and
    /// the file of a tenant is `<tenants>/<tenant id>/database/<database name>.sqlite`
    /// ([`TenantFolders::database`]). `tenants` must be an absolute path to an existing directory;
    /// [`create_folder`](Self::create_folder) makes the folder of a new tenant.
    ///
    /// # Errors
    ///
    /// [`SqliteError::DirectoryNotAbsolute`], [`SqliteError::DirectoryUnavailable`] or
    /// [`SqliteError::DirectoryNotADirectory`].
    pub fn new(tenants: &Path) -> Result<Self, SqliteError> {
        Self::open(tenants, Layout::TenantFolders)
    }

    /// The flat layout: every tenant's file is `<directory>/<database name>.sqlite`. For
    /// applications that already keep their files that way.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn flat(directory: &Path) -> Result<Self, SqliteError> {
        Self::open(directory, Layout::Flat)
    }

    fn open(directory: &Path, layout: Layout) -> Result<Self, SqliteError> {
        if !directory.is_absolute() {
            return Err(SqliteError::DirectoryNotAbsolute);
        }
        let canonical = std::fs::canonicalize(directory)
            .map_err(|error| SqliteError::DirectoryUnavailable(error.kind()))?;
        if !canonical.is_dir() {
            return Err(SqliteError::DirectoryNotADirectory);
        }
        let identity = match layout {
            // `<id>` cannot be a tenant id or a file name, so it never equals a real directory.
            Layout::TenantFolders => canonical.join("<id>").join(DATABASE),
            Layout::Flat => canonical.clone(),
        };
        Ok(Self {
            configured: directory.to_path_buf(),
            canonical,
            layout,
            identity,
        })
    }

    /// The canonical path of the directory: the parent of the tenant folders, or the directory of
    /// the files in the flat layout.
    pub fn path(&self) -> &Path {
        &self.canonical
    }

    /// Tells one set of tenant files from another: equal for two values of the same directory and
    /// layout, different otherwise. Not a path to open.
    pub fn identity(&self) -> &Path {
        &self.identity
    }

    pub(super) fn layout(&self) -> Layout {
        self.layout
    }

    /// Fails with [`SqliteError::DirectoryMoved`] when the configured path now resolves somewhere
    /// else, such as after a symlink was repointed. Call before any file operation.
    ///
    /// # Errors
    ///
    /// [`SqliteError::DirectoryUnavailable`] when the path can't be resolved, or
    /// [`SqliteError::DirectoryMoved`] when it no longer matches the canonical path.
    pub fn ensure_unchanged(&self) -> Result<(), SqliteError> {
        let now = std::fs::canonicalize(&self.configured)
            .map_err(|error| SqliteError::DirectoryUnavailable(error.kind()))?;
        if now == self.canonical {
            Ok(())
        } else {
            Err(SqliteError::DirectoryMoved)
        }
    }

    /// The directory `tenant`'s file is in. An existing folder on the way that is a link, is not a
    /// directory or resolves elsewhere is refused, so one tenant's folder can never be another's.
    /// A folder that does not exist yet is accepted.
    pub(super) fn folder_of(&self, tenant: &TenantId) -> Result<PathBuf, SqliteError> {
        self.ensure_unchanged()?;
        if self.layout == Layout::Flat {
            return Ok(self.canonical.clone());
        }
        let folders = TenantFolders::new(&self.canonical);
        let database = folders.database(tenant);
        for folder in [folders.folder(tenant), database.clone()] {
            check_folder(&folder)?;
        }
        Ok(database)
    }

    /// Makes the folder of `tenant`'s file when it does not exist (`<id>/database`, on Unix for
    /// the current user only). Does nothing in the flat layout. Call it before the file is created:
    /// SQLite does not make folders.
    ///
    /// # Errors
    ///
    /// As [`TenantFile::for_tenant`](super::TenantFile::for_tenant), and [`SqliteError::Io`] when the
    /// folder can't be made.
    pub fn create_folder(&self, tenant: &TenantId) -> Result<(), SqliteError> {
        let folder = self.folder_of(tenant)?;
        if self.layout == Layout::Flat || folder.is_dir() {
            return Ok(());
        }
        let io = |error: std::io::Error| SqliteError::Io {
            operation: "create tenant folder",
            kind: error.kind(),
        };
        let parent = TenantFolders::new(&self.canonical).folder(tenant);
        std::fs::create_dir_all(parent).map_err(io)?;
        #[cfg(unix)]
        let made = {
            use std::os::unix::fs::DirBuilderExt as _;
            std::fs::DirBuilder::new().mode(0o700).create(&folder)
        };
        #[cfg(not(unix))]
        let made = std::fs::create_dir(&folder);
        match made {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(io(error)),
            _ => self.folder_of(tenant).map(drop),
        }
    }
}

/// Refuses an existing entry that is not a real directory at exactly this path. Never follows a
/// link: `symlink_metadata` is used first (a Windows junction counts as a link there).
fn check_folder(folder: &Path) -> Result<(), SqliteError> {
    let io = |operation| {
        move |error: std::io::Error| SqliteError::Io {
            operation,
            kind: error.kind(),
        }
    };
    let metadata = match std::fs::symlink_metadata(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other.map_err(io("inspect folder"))?,
    };
    if !metadata.file_type().is_dir() {
        return Err(SqliteError::OutsideDirectory);
    }
    let canonical = std::fs::canonicalize(folder).map_err(io("canonicalize folder"))?;
    if canonical == folder {
        Ok(())
    } else {
        Err(SqliteError::OutsideDirectory)
    }
}

impl fmt::Debug for SqliteDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteDirectory").finish_non_exhaustive()
    }
}
