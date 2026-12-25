//! The folder of one tenant, and the only place its paths are computed.
//!
//! ```text
//! storage/tenants/<tenant id>/
//!   files/      root of the tenant's disk (`tenant_disk`, site assets)
//!   database/   its SQLite file, with the -wal and -shm files (ADR-0009)
//!   backups/    what `tenant:backup` writes, for every engine
//! ```
//!
//! The disk root is `files/`, never the tenant folder itself: application code, a crafted upload
//! path or a disk served to the public can then not name the tenant's own database or backups.
//!
//! Every function takes a [`TenantId`], which is `[a-z0-9][a-z0-9_-]{0,63}` and no Windows device
//! name, so an id is always one plain path segment and two ids never share a folder, also on a file
//! system that ignores letter case. Raw text is never accepted. Nothing here touches the disk.

use std::path::{Path, PathBuf};

use crate::tenant::TenantId;

/// Default parent of the tenant folders, relative to the application base path.
pub const DEFAULT_TENANTS_BASE: &str = "storage/tenants";
/// The folder inside a tenant folder that is the root of the tenant's disk.
pub const FILES: &str = "files";
/// The folder inside a tenant folder that holds its SQLite file.
pub const DATABASE: &str = "database";
/// The folder inside a tenant folder that holds its backups.
pub const BACKUPS: &str = "backups";

/// The parent of every tenant folder, and the paths inside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantFolders {
    base: PathBuf,
}

impl Default for TenantFolders {
    /// [`DEFAULT_TENANTS_BASE`], relative.
    fn default() -> Self {
        Self::new(DEFAULT_TENANTS_BASE)
    }
}

impl TenantFolders {
    /// Tenant folders directly inside `base`.
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    /// The default folders of an application: `storage/tenants` under its base path.
    pub fn of_application(base_path: &Path) -> Self {
        Self::new(base_path.join(DEFAULT_TENANTS_BASE))
    }

    /// The parent of every tenant folder.
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Everything of one tenant: `<base>/<id>`.
    pub fn folder(&self, tenant: &TenantId) -> PathBuf {
        self.base.join(tenant.as_str())
    }

    /// The root of the tenant's local disk: `<base>/<id>/files`.
    pub fn files(&self, tenant: &TenantId) -> PathBuf {
        self.folder(tenant).join(FILES)
    }

    /// Where the tenant's SQLite file is: `<base>/<id>/database`.
    pub fn database(&self, tenant: &TenantId) -> PathBuf {
        self.folder(tenant).join(DATABASE)
    }

    /// Where the tenant's backups go by default: `<base>/<id>/backups`. Dropping a tenant never
    /// deletes it: the backup made just before the drop is in there.
    pub fn backups(&self, tenant: &TenantId) -> PathBuf {
        self.folder(tenant).join(BACKUPS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> TenantId {
        TenantId::new(text).unwrap()
    }

    #[test]
    fn every_path_is_inside_the_tenants_own_folder() {
        let folders = TenantFolders::default();
        let acme = Path::new("storage/tenants").join("acme");
        assert_eq!(folders.folder(&id("acme")), acme);
        assert_eq!(folders.files(&id("acme")), acme.join("files"));
        assert_eq!(folders.database(&id("acme")), acme.join("database"));
        assert_eq!(folders.backups(&id("acme")), acme.join("backups"));
        assert!(!folders.files(&id("acme1")).starts_with(&acme));
    }

    #[test]
    fn the_disk_root_holds_neither_the_database_nor_the_backups() {
        let folders = TenantFolders::new("t");
        let files = folders.files(&id("a"));
        for outside in [folders.database(&id("a")), folders.backups(&id("a"))] {
            assert!(!outside.starts_with(&files) && !files.starts_with(&outside));
        }
    }

    #[test]
    fn an_id_that_could_leave_the_base_cannot_be_built() {
        for bad in ["..", ".", "a/b", r"a\b", "C:", "nul", "con", "", "A"] {
            assert!(TenantId::new(bad).is_err(), "{bad:?}");
        }
    }
}
