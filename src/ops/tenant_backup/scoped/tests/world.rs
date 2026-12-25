//! Two SQLite tenants, `a` and `b`, each with a database and files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::Connection;

use super::super::{FileLimits, ScopedBackupReport, ScopedBackups, ScopedRestoreReport};
use super::Scratch;
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::fake_backend::{FakeBackend, block_on};
use crate::ops::admin::{TenantAdmin, TenantSummary};
use crate::ops::backup::{
    BackupError, BackupLocation, BackupScope, BackupSettings, StopFlag, SystemRunner,
    TenantConnections,
};
use crate::ops::restore::{PreRestoreBackup, RestoreRequest};
use crate::ops::tenant_backup::{BackupEngine, TenantBackups};
use crate::sqlite::SqliteDirectory;
use crate::tenant_folder::TenantFolders;
use crate::{DatabaseName, Secret, TenantDatabase, TenantId, TenantStatus};

pub(super) fn id(tenant: &str) -> TenantId {
    TenantId::new(tenant).unwrap()
}

pub(super) struct Connections;

impl TenantConnections for Connections {
    fn connection<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, BackendResult<Option<TenantDatabase>>> {
        Box::pin(async move {
            Ok(Some(TenantDatabase {
                host: "unused".into(),
                name: DatabaseName::new(&format!("tenant_{id}")).unwrap(),
                username: "unused".into(),
                password: Secret::new("unused"),
                engine: None,
            }))
        })
    }
}

/// Answers with these statuses, one after the other, then with the last.
pub(super) struct Admin(Mutex<Vec<TenantStatus>>);

impl Admin {
    pub(super) fn says(statuses: &[TenantStatus]) -> Self {
        Self(Mutex::new(statuses.iter().rev().copied().collect()))
    }
}

impl TenantAdmin for Admin {
    fn central_database(&self) -> &str {
        "central_db"
    }
    fn list(&self) -> BoxFuture<'_, BackendResult<Vec<TenantSummary>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn find<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, BackendResult<Option<TenantSummary>>> {
        let mut left = self.0.lock().unwrap();
        let status = *left.last().unwrap();
        if left.len() > 1 {
            left.pop();
        }
        let found = TenantSummary {
            id: id.clone(),
            status,
            domains: vec![],
            host: "unused".into(),
            database: DatabaseName::new(&format!("tenant_{id}")).unwrap(),
        };
        Box::pin(async { Ok(Some(found)) })
    }
    fn drop_tenant<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        Box::pin(async { Err(BackendError::new("not used")) })
    }
}

/// Every file below a folder with what is in it; a folder has `None`.
pub(super) type Tree = BTreeMap<String, Option<Vec<u8>>>;

pub(super) fn tree(root: &Path) -> Tree {
    fn walk(dir: &Path, below: &str, out: &mut Tree) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let name = format!("{below}{}", entry.file_name().into_string().unwrap());
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), &format!("{name}/"), out);
                out.insert(name, None);
            } else {
                out.insert(name, Some(std::fs::read(entry.path()).unwrap()));
            }
        }
    }
    let mut out = Tree::new();
    if root.exists() {
        walk(root, "", &mut out);
    }
    out
}

pub(super) struct World {
    scratch: Scratch,
    pub(super) folders: TenantFolders,
    pub(super) limits: FileLimits,
    pub(super) stop: StopFlag,
    engine: BackupEngine,
    location: BackupLocation,
    settings: BackupSettings,
    backend: FakeBackend,
}

impl World {
    /// Each tenant's note is `<id>-old`, and its files are a logo, a text two folders down that says
    /// the same as the note, and an empty folder.
    pub(super) fn new() -> Self {
        let scratch = Scratch::new();
        let folders = TenantFolders::new(&scratch.0);
        let directory = Arc::new(SqliteDirectory::new(&scratch.0).unwrap());
        let world = Self {
            location: BackupLocation::TenantFolders(folders.clone()),
            limits: FileLimits::default(),
            stop: StopFlag::default(),
            engine: BackupEngine::Sqlite(directory.clone()),
            settings: BackupSettings::new("unused"),
            backend: FakeBackend::default()
                .tenant("a", "a.example", &[], &[])
                .tenant("b", "b.example", &[], &[]),
            folders,
            scratch,
        };
        for tenant in ["a", "b"] {
            directory.create_folder(&id(tenant)).unwrap();
            let conn = world.open(tenant);
            conn.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE notes (v TEXT)")
                .unwrap();
            conn.execute_batch("INSERT INTO notes VALUES ('')").unwrap();
            world.put(tenant, "logo.png", &[0x89; 3000]);
            std::fs::create_dir_all(world.files(tenant).join("empty")).unwrap();
            world.write(tenant, &format!("{tenant}-old"));
        }
        world
    }

    /// As with `TENANCY_PRO_BACKUP_DIR`.
    pub(super) fn keep_backups_in(&mut self, dir: &Path) {
        self.location = BackupLocation::Directory(dir.to_path_buf());
    }

    /// The time limit of one step.
    pub(super) fn within(&mut self, limit: std::time::Duration) {
        self.settings.timeout = limit;
    }

    pub(super) fn base(&self) -> &Path {
        &self.scratch.0
    }

    pub(super) fn files(&self, tenant: &str) -> PathBuf {
        self.folders.files(&id(tenant))
    }

    pub(super) fn backups_dir(&self, tenant: &str) -> PathBuf {
        self.folders.backups(&id(tenant))
    }

    pub(super) fn open(&self, tenant: &str) -> Connection {
        let file = format!("tenant_{tenant}.sqlite");
        Connection::open(self.folders.database(&id(tenant)).join(file)).unwrap()
    }

    pub(super) fn put(&self, tenant: &str, name: &str, contents: &[u8]) {
        let path = self.files(tenant).join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    /// Writes `value` into the database and into a file.
    pub(super) fn write(&self, tenant: &str, value: &str) {
        self.open(tenant)
            .execute("UPDATE notes SET v = ?1", [value])
            .unwrap();
        self.put(tenant, "docs/2026/note.txt", value.as_bytes());
    }

    /// The value in the database, and the one in the file.
    pub(super) fn read(&self, tenant: &str) -> (String, String) {
        let conn = self.open(tenant);
        let note = conn.query_row("SELECT v FROM notes", [], |row| row.get(0));
        let file = std::fs::read_to_string(self.files(tenant).join("docs/2026/note.txt"));
        (note.unwrap(), file.unwrap_or_default())
    }

    pub(super) fn backups(&self) -> ScopedBackups<'_> {
        ScopedBackups {
            database: TenantBackups {
                backend: &self.backend,
                connections: &Connections,
                runner: &SystemRunner,
                engine: &self.engine,
                location: &self.location,
                settings: &self.settings,
                stop: self.stop.clone(),
            },
            folders: Some(self.folders.clone()),
            limits: self.limits,
        }
    }

    pub(super) fn backup(
        &self,
        tenant: &str,
        scope: BackupScope,
        at: u64,
    ) -> Result<ScopedBackupReport, BackupError> {
        block_on(self.backups().backup(tenant, scope, at))
    }

    /// Restores into a suspended tenant after a backup named with the time `before`.
    pub(super) fn restore(
        &self,
        tenant: &str,
        file: &str,
        before: u64,
    ) -> Result<ScopedRestoreReport, BackupError> {
        let request = request(tenant, file, before);
        self.restore_as(&Admin::says(&[TenantStatus::Suspended]), &request)
    }

    pub(super) fn restore_as(
        &self,
        admin: &Admin,
        request: &RestoreRequest<'_>,
    ) -> Result<ScopedRestoreReport, BackupError> {
        block_on(self.backups().restore(admin, request))
    }

    /// The names in the tenant's folder.
    pub(super) fn names(&self, tenant: &str) -> Vec<String> {
        names(&self.folders.folder(&id(tenant)))
    }

    /// The names in its directory of backups, without the lock file.
    pub(super) fn stored(&self, tenant: &str) -> Vec<String> {
        let mut names = names(&self.backups_dir(tenant));
        names.retain(|name| !name.ends_with(".lock"));
        names
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

pub(super) fn request<'a>(tenant: &'a str, file: &'a str, before: u64) -> RestoreRequest<'a> {
    RestoreRequest::new(tenant, file)
        .confirmed(tenant)
        .backup(Some(PreRestoreBackup {
            routines: false,
            unix_secs: before,
        }))
}
