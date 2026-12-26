//! SQLite tenant files as the source and target of a move ([`crate::moves`]).

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;

use laravel::config::database::{ConnectionConfig, SqliteOptions};

use super::{SqliteDirectory, SqliteError, TenantFile};
use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::moves::place::Place;
use crate::moves::server::{MoveServer, NewDatabase};
use crate::pool::ConnectionEngine;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantDatabase, TenantId};

/// What is beside a database file, and the lock file of its migrations.
const BESIDE: [&str; 4] = ["-wal", "-shm", "-journal", ".migrate-lock"];

pub(crate) struct SqliteMoveServer {
    directory: Arc<SqliteDirectory>,
}

fn refused(error: SqliteError) -> BackendError {
    BackendError::new(error.to_string())
}

/// The kind only: the text of an I/O error may name a path.
fn failed(what: &str, kind: ErrorKind) -> BackendError {
    BackendError::new(format!("{what} failed ({kind:?})"))
}

/// Windows does not remove a file that any program has open (`ERROR_SHARING_VIOLATION`).
fn still_open(error: &std::io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(32)
}

impl SqliteMoveServer {
    pub(crate) fn new(directory: Arc<SqliteDirectory>) -> Self {
        Self { directory }
    }

    fn file(&self, tenant: &TenantId, name: &DatabaseName) -> BackendResult<PathBuf> {
        let file = TenantFile::for_tenant(&self.directory, tenant, name).map_err(refused)?;
        Ok(file.path().to_path_buf())
    }

    fn make(&self, new: &NewDatabase) -> BackendResult<()> {
        self.directory.create_folder(&new.tenant).map_err(refused)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.file(&new.tenant, &new.name)?)
            .map(drop)
            .map_err(|e| failed("creating the new database file", e.kind()))
    }

    /// The file last: while it is there, the move is not cleaned up.
    fn remove(&self, tenant: &TenantId, name: &DatabaseName) -> BackendResult<()> {
        let file = self.file(tenant, name)?;
        let beside = BESIDE.map(|suffix| {
            let mut name = file.clone().into_os_string();
            name.push(suffix);
            PathBuf::from(name)
        });
        for path in beside.into_iter().chain([file]) {
            match std::fs::remove_file(path) {
                Err(e) if still_open(&e) => {
                    return Err(BackendError::new(
                        "a database file is still open, for example in a web server that has not \
                         closed its idle connections yet; try again when it has",
                    ));
                }
                Err(e) if e.kind() != ErrorKind::NotFound => {
                    return Err(failed("removing a database file", e.kind()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl MoveServer for SqliteMoveServer {
    fn engine(&self) -> BackendResult<ConnectionEngine> {
        Ok(ConnectionEngine::Sqlite)
    }

    fn planned(&self, new: &NewDatabase) -> BackendResult<Place> {
        Ok(Place {
            engine: Some(ConnectionEngine::Sqlite.as_str().to_owned()),
            database: Some(new.name.as_str().to_owned()),
            ..Place::default()
        })
    }

    fn ready<'a>(&'a self, _: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move { self.directory.ensure_unchanged().map_err(refused) })
    }

    fn create<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move { self.make(new) })
    }

    fn filling(&self, new: &NewDatabase) -> BackendResult<ConnectionConfig> {
        let options = SqliteOptions::new()
            .filename(self.file(&new.tenant, &new.name)?)
            .create_if_missing(false);
        Ok(ConnectionConfig::sqlite(options))
    }

    fn login<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<Place>> {
        Box::pin(async move { self.planned(new) })
    }

    fn drop_new<'a>(&'a self, new: &'a NewDatabase) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move { self.remove(&new.tenant, &new.name) })
    }

    fn holds(&self, _: &Place) -> bool {
        true
    }

    fn open(&self, place: &Place) -> BackendResult<TenantDatabase> {
        Ok(TenantDatabase {
            host: String::new(),
            name: place.name()?,
            username: String::new(),
            password: Secret::new(""),
            engine: Some(ConnectionEngine::Sqlite),
        })
    }

    fn drop_kept<'a>(
        &'a self,
        tenant: &'a TenantId,
        place: &'a Place,
    ) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async move { self.remove(tenant, &place.name()?) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[laravel::test]
    async fn a_file_is_made_once_and_removed_as_often_as_asked() {
        let root = std::env::temp_dir().join(format!("tp-move-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let server = SqliteMoveServer::new(Arc::new(SqliteDirectory::new(&root).unwrap()));
        let new = NewDatabase {
            tenant: TenantId::new("acme").unwrap(),
            name: DatabaseName::new("tenant_acme_v1").unwrap(),
            proof: 1,
        };
        server.drop_new(&new).await.expect("nothing there");
        server.create(&new).await.unwrap();
        assert!(
            server.create(&new).await.is_err(),
            "never over another file"
        );
        let file = server.file(&new.tenant, &new.name).unwrap();
        let mut wal = file.clone().into_os_string();
        wal.push("-wal");
        std::fs::write(&wal, b"x").unwrap();
        server.drop_new(&new).await.unwrap();
        assert!(!file.exists() && !PathBuf::from(wal).exists());
        server.drop_new(&new).await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// As SQLite opens it: without the right for others to remove it.
    #[cfg(windows)]
    #[laravel::test]
    async fn a_file_that_a_server_has_open_stays_and_the_error_says_why() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::temp_dir().join(format!("tp-move-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let server = SqliteMoveServer::new(Arc::new(SqliteDirectory::new(&root).unwrap()));
        let new = NewDatabase {
            tenant: TenantId::new("acme").unwrap(),
            name: DatabaseName::new("tenant_acme_v1").unwrap(),
            proof: 1,
        };
        server.create(&new).await.unwrap();
        let file = server.file(&new.tenant, &new.name).unwrap();
        let read_and_write = 3;
        let open = OpenOptions::new()
            .read(true)
            .share_mode(read_and_write)
            .open(&file)
            .unwrap();
        let why = server.drop_new(&new).await.unwrap_err().to_string();
        assert!(why.contains("still open"), "{why}");
        assert!(file.exists());
        drop(open);
        server.drop_new(&new).await.unwrap();
        assert!(!file.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
