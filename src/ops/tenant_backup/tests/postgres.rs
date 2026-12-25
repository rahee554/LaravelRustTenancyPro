//! The order of a PostgreSQL backup and restore, with a fake server and fake tools. The live run is
//! `tests/postgres_backup_live.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::middleware::ConnectionSettings;
use crate::postgres::backup::{PgLogin, PgState};
use crate::postgres::{PgBackup, PostgresConnectionSettings};
use crate::secret::Secret;
use crate::tenant::DatabaseName;

mod app;
mod backup;
mod cut_off;
mod fakes;
mod logins;
mod lost_lock;
mod restore;
use app::{App, block_on};
use fakes::{Server, Tools};

const LIST: &str = ";\n; Archive created at 2026-12-25\n;\n\
    215; 1259 16386 TABLE public notes tr_a\n";

struct Case {
    app: App,
    server: Arc<Server>,
    tools: Tools,
    engine: BackupEngine,
    location: BackupLocation,
    dir: PathBuf,
    routines: bool,
    stop: StopFlag,
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn case(name: &str, owner: bool, server: Server) -> Case {
    let dir = std::env::temp_dir().join(format!("tp-pgb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let second = Duration::from_secs(1);
    let server = Arc::new(server);
    let mut pg = PgBackup::new(PostgresConnectionSettings::new(ConnectionSettings {
        acquire_timeout: second.into(),
        idle_timeout: second.into(),
    }))
    .with_server(server.clone());
    if owner {
        pg = pg.with_owner("owner", Secret::new("owner-pw"));
    }
    Case {
        app: App::default(),
        tools: Tools {
            archive: b"PGDMP archive",
            list: LIST,
            fails: None,
            then: None,
            server: server.clone(),
            ran: Mutex::default(),
        },
        server,
        engine: BackupEngine::Postgres(pg),
        location: BackupLocation::Directory(dir.clone()),
        dir,
        routines: false,
        stop: StopFlag::default(),
    }
}

impl Case {
    fn with<T>(&self, run: impl FnOnce(TenantBackups<'_>) -> T) -> T {
        let settings = BackupSettings {
            routines: self.routines,
            ..BackupSettings::new("unused")
        };
        run(TenantBackups {
            backend: &self.app,
            connections: &self.app,
            runner: &self.tools,
            engine: &self.engine,
            location: &self.location,
            settings: &settings,
            stop: self.stop.clone(),
        })
    }
    fn backup(&self, id: &str, at: u64) -> Result<BackupReport, BackupError> {
        self.with(|b| block_on(b.backup(id, at)))
    }
    /// Restores `file` into tenant `a`, without the backup before it.
    fn restore(&self, file: &str, force: bool) -> Result<RestoreReport, BackupError> {
        let mut request = RestoreRequest::new("a", file).confirmed("a").backup(None);
        request.force = force;
        self.with(|b| block_on(b.restore(&self.app, &request)))
    }
    /// Restores `a-1.dump` into tenant `a`, with the backup before it, `a-9.dump`.
    fn restore_and_save(&self) -> Result<RestoreReport, BackupError> {
        let request = RestoreRequest::new("a", "a-1.dump")
            .confirmed("a")
            .forced(true)
            .backup(Some(PreRestoreBackup {
                routines: false,
                unix_secs: 9,
            }));
        self.with(|b| block_on(b.restore(&self.app, &request)))
    }
    /// `tenant:restore a --put-back`; the backup it takes is `a-9.dump`.
    fn put_back(&self) -> Result<PutBackReport, BackupError> {
        let request = RestoreRequest::new("a", "")
            .confirmed("a")
            .backup(Some(PreRestoreBackup {
                routines: false,
                unix_secs: 9,
            }));
        self.with(|b| block_on(b.put_back(&self.app, &request)))
    }
    fn steps(&self) -> Vec<String> {
        std::mem::take(&mut *self.server.ran.lock().unwrap())
    }
    fn tools(&self) -> Vec<String> {
        std::mem::take(&mut *self.tools.ran.lock().unwrap())
    }
    fn holds(&self) -> PgState {
        self.server.holds.lock().unwrap().clone()
    }
    /// The names in the directory of the backups.
    fn files(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.dir).unwrap();
        let name = |e: std::io::Result<std::fs::DirEntry>| e.unwrap().file_name();
        let mut names: Vec<_> = entries.map(|e| name(e).into_string().unwrap()).collect();
        names.sort();
        names
    }
    /// An archive without a manifest, for `--force`.
    fn archive(&self) {
        std::fs::write(self.dir.join("a-1.dump"), b"PGDMP archive").unwrap();
    }
}

fn tables(relations: i64) -> PgState {
    PgState {
        relations,
        objects: relations,
        ..PgState::default()
    }
}

/// The tenant has three tables and the archive brings two, so one can be told from the other.
fn holding() -> Server {
    Server {
        holds: Mutex::new(tables(3)),
        loads: tables(2),
        ..Server::default()
    }
}
