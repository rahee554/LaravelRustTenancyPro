//! Backup and restore of SQLite tenants with real files: two tenants, each in its own folder.
#![cfg(feature = "sqlite")]

mod backup_common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use backup_common::*;
use laravel_rust_tenancy_pro::backend::{BackendError, BackendResult, BoxFuture};
use laravel_rust_tenancy_pro::ops::backup::{
    BackupError, BackupLocation, BackupReport, BackupSettings, StopFlag,
};
use laravel_rust_tenancy_pro::ops::delete::{
    BeforeDrop, DeletionSchedule, PurgeOutcome, ScheduledDeletion, purge_due,
};
use laravel_rust_tenancy_pro::ops::restore::{RestoreReport, RestoreRequest};
use laravel_rust_tenancy_pro::ops::tenant_backup::{
    BackupEngine, BackupTenantBeforeDrop, TenantBackups,
};
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::{DatabaseName, TenantFolders, TenantId, TenantStatus};
use rusqlite::Connection;

struct World {
    base: PathBuf,
    folders: TenantFolders,
    engine: BackupEngine,
    location: BackupLocation,
    runner: FakeRunner,
    settings: BackupSettings,
    stop: StopFlag,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn id(tenant: &str) -> TenantId {
    TenantId::new(tenant).unwrap()
}

/// Tenants `a` and `b`, whose notes hold `a-old` and `b-old`, with a write-ahead log.
fn world(name: &str) -> World {
    let base = dir(&format!("sqlite-{name}")).canonicalize().unwrap();
    let folders = TenantFolders::new(&base);
    let directory = SqliteDirectory::new(&base).unwrap();
    for tenant in ["a", "b"] {
        directory.create_folder(&id(tenant)).unwrap();
    }
    let world = World {
        engine: BackupEngine::Sqlite(Arc::new(directory)),
        location: BackupLocation::TenantFolders(folders.clone()),
        runner: FakeRunner::new(DUMP_A),
        settings: BackupSettings::new("unused"),
        stop: StopFlag::default(),
        folders,
        base,
    };
    for tenant in ["a", "b"] {
        let conn = world.open(tenant);
        conn.execute_batch(&format!(
            "PRAGMA journal_mode = WAL; CREATE TABLE notes (v TEXT); \
             INSERT INTO notes VALUES ('{tenant}-old')"
        ))
        .unwrap();
    }
    world
}

impl World {
    fn live(&self, tenant: &str) -> PathBuf {
        let name = format!("tenant_{tenant}.sqlite");
        self.folders.database(&id(tenant)).join(name)
    }
    fn open(&self, tenant: &str) -> Connection {
        Connection::open(self.live(tenant)).unwrap()
    }
    fn write(&self, tenant: &str, value: &str) {
        let sql = format!("UPDATE notes SET v = '{value}'");
        self.open(tenant).execute_batch(&sql).unwrap();
    }
    fn note(&self, tenant: &str) -> String {
        note(&self.open(tenant))
    }
    fn backups(&self) -> TenantBackups<'_> {
        static BACKEND: std::sync::LazyLock<Backend> =
            std::sync::LazyLock::new(|| Backend(vec!["a", "b"]));
        static CONNECTIONS: std::sync::LazyLock<Connections> =
            std::sync::LazyLock::new(connections);
        TenantBackups {
            backend: &*BACKEND,
            connections: &*CONNECTIONS,
            runner: &self.runner,
            engine: &self.engine,
            location: &self.location,
            settings: &self.settings,
            stop: self.stop.clone(),
        }
    }
    fn backup(&self, tenant: &str, at: u64) -> Result<BackupReport, BackupError> {
        block_on(self.backups().backup(tenant, at))
    }
    fn restore(&self, request: &RestoreRequest<'_>) -> Result<RestoreReport, BackupError> {
        block_on(self.backups().restore(&suspended(), request))
    }
    /// The files beside the live database of `tenant` that are not SQLite's own.
    fn leftovers(&self, tenant: &str) -> Vec<String> {
        listing(&self.folders.database(&id(tenant)))
            .into_iter()
            .filter(|name| name.contains("restoring"))
            .collect()
    }
}

fn note(conn: &Connection) -> String {
    conn.query_row("SELECT v FROM notes", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn restoring_one_tenant_brings_its_old_value_back_and_leaves_the_other() {
    let w = world("round");
    let report = w.backup("a", 10).unwrap();
    assert_eq!(report.file, w.folders.backups(&id("a")).join("a-10.sqlite"));
    w.write("a", "a-new");
    w.write("b", "b-new");
    // The application still has the tenant's database open.
    let app = w.open("a");
    assert_eq!(note(&app), "a-new");

    let request = RestoreRequest::new("a", "a-10.sqlite")
        .confirmed("a")
        .backup(backup_at(20));
    let report = w.restore(&request).unwrap();
    assert_eq!(
        note(&app),
        "a-old",
        "the open connection sees the restored data"
    );
    assert_eq!((w.note("a"), w.note("b")), ("a-old".into(), "b-new".into()));
    app.execute_batch("UPDATE notes SET v = 'a-later'").unwrap();
    assert_eq!(w.note("a"), "a-later", "and writes to the file others read");

    // The data from before the restore is a backup of its own.
    let safety = report.pre_restore_backup.unwrap();
    assert!(safety.ends_with("a-20.sqlite"));
    w.restore(&request_for("a-20.sqlite")).unwrap();
    assert_eq!(w.note("a"), "a-new");
    assert!(w.runner.calls().is_empty(), "no tool ran");
    assert!(w.leftovers("a").is_empty());
    let names = listing(&w.folders.backups(&id("a")));
    assert_eq!(
        names,
        [
            "a-10.sqlite",
            "a-10.sqlite.manifest",
            "a-20.sqlite",
            "a-20.sqlite.manifest"
        ]
    );
    assert!(!w.folders.backups(&id("b")).exists());
}

/// A confirmed restore of `a` without the backup before it.
fn request_for(file: &str) -> RestoreRequest<'_> {
    request("a", file)
}

#[test]
fn a_backup_of_another_tenant_is_refused() {
    let w = world("foreign");
    w.backup("b", 1).unwrap();
    let (from, to) = (w.folders.backups(&id("b")), w.folders.backups(&id("a")));
    // Not reachable at all in the default layout, whatever the name.
    for name in ["b-1.sqlite", "../../b/backups/b-1.sqlite"] {
        assert!(w.restore(&request_for(name)).is_err(), "{name}");
    }
    // Copied over, its manifest still names `b`.
    for suffix in ["", ".manifest"] {
        std::fs::copy(
            from.join(format!("b-1.sqlite{suffix}")),
            to.join(format!("a-1.sqlite{suffix}")),
        )
        .unwrap();
    }
    let err = w.restore(&request_for("a-1.sqlite")).unwrap_err();
    assert!(matches!(err, BackupError::OtherTenant { .. }), "{err}");
    assert_eq!(w.note("a"), "a-old");
    // Without a manifest nothing says whose it is.
    std::fs::remove_file(to.join("a-1.sqlite.manifest")).unwrap();
    let err = w.restore(&request_for("a-1.sqlite")).unwrap_err();
    assert!(matches!(err, BackupError::DatabaseMismatch { .. }), "{err}");
    assert_eq!(w.note("a"), "a-old");
    // `--force` is the owner's word for it, as for a MySQL dump without a header.
    w.restore(&request_for("a-1.sqlite").forced(true)).unwrap();
    assert_eq!((w.note("a"), w.note("b")), ("b-old".into(), "b-old".into()));
}

#[test]
fn a_damaged_cut_or_foreign_file_changes_nothing_even_with_force() {
    let w = world("damaged");
    let conn = w.open("a");
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000) \
         INSERT INTO notes SELECT 'a-old' FROM n",
    )
    .unwrap();
    w.backup("a", 1).unwrap();
    let dir = w.folders.backups(&id("a"));
    let whole = std::fs::read(dir.join("a-1.sqlite")).unwrap();
    let mut changed = whole.clone();
    changed[9000..9100].fill(0x5a);
    let cases: [(&str, Vec<u8>); 5] = [
        ("cut", whole[..whole.len() / 2].to_vec()),
        ("damaged", changed),
        ("text", DUMP_A.as_bytes().to_vec()),
        ("archive", b"PGDMP not for SQLite".to_vec()),
        ("empty", vec![]),
    ];
    w.write("a", "a-new");
    for (name, bytes) in cases {
        for manifest in [true, false] {
            let file = format!("{name}-{manifest}.sqlite");
            std::fs::write(dir.join(&file), &bytes).unwrap();
            if manifest {
                let to = dir.join(format!("{file}.manifest"));
                std::fs::copy(dir.join("a-1.sqlite.manifest"), to).unwrap();
            }
            let err = w.restore(&request_for(&file).forced(true)).unwrap_err();
            assert!(
                matches!(err, BackupError::DamagedBackup(_)),
                "{file}: {err}"
            );
            assert_eq!(w.note("a"), "a-new", "{file}");
        }
    }
    for other in ["a.sql", "a.dump"] {
        std::fs::write(dir.join(other), &whole).unwrap();
        let err = w.restore(&request_for(other).forced(true)).unwrap_err();
        assert!(
            matches!(err, BackupError::WrongEngine { .. }),
            "{other}: {err}"
        );
    }
    assert!(w.leftovers("a").is_empty());
}

/// Another connection holds the write lock for longer than the restore waits.
#[test]
fn a_restore_that_fails_in_the_middle_leaves_the_old_data() {
    let mut w = world("middle");
    w.backup("a", 1).unwrap();
    w.write("a", "a-new");
    let writer = w.open("a");
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    w.settings.timeout = Duration::from_secs(2);
    let err = w.restore(&request_for("a-1.sqlite")).unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(w.note("a"), "a-new");
    assert!(w.leftovers("a").is_empty(), "the staged copy is removed");
    w.settings.timeout = Duration::from_secs(60);
    w.restore(&request_for("a-1.sqlite")).unwrap();
    assert_eq!(w.note("a"), "a-old");
}

/// The restore is stopped after it has written pages of the new data to the write-ahead log.
#[test]
fn a_restore_stopped_while_it_writes_leaves_the_old_data() {
    let w = world("half-written");
    let app = w.open("a"); // keeps the log in place, as a running application does
    app.execute_batch(
        "CREATE TABLE big (v BLOB); WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n \
         WHERE i < 64) INSERT INTO big SELECT randomblob(1048576) FROM n",
    )
    .unwrap();
    w.backup("a", 1).unwrap();
    app.execute_batch(
        "DELETE FROM big; UPDATE notes SET v = 'a-new'; PRAGMA wal_checkpoint(TRUNCATE)",
    )
    .unwrap();
    let log = PathBuf::from(format!("{}-wal", w.live("a").display()));
    let size = || std::fs::metadata(&log).map_or(0, |m| m.len());
    let before = size();
    let done = std::sync::atomic::AtomicBool::new(false);
    let (outcome, written) = std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                let now = size();
                if now > before + 1_000_000 {
                    w.stop.stop();
                    return now;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            0
        });
        let outcome = w.restore(&request_for("a-1.sqlite"));
        done.store(true, Ordering::Relaxed);
        (outcome, watcher.join().unwrap())
    });
    assert!(written > 0, "pages of the restore were in the log");
    let err = outcome.unwrap_err();
    assert!(matches!(err, BackupError::NotRestored { .. }), "{err}");
    let rows = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM big", [], |row| row.get(0))
            .unwrap()
    };
    for conn in [&app, &w.open("a")] {
        assert_eq!((note(conn), rows(conn)), ("a-new".to_owned(), 0));
    }
    let ok: String = app
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
    app.execute_batch("UPDATE notes SET v = 'a-later'")
        .expect("no lock is left");
    assert!(w.leftovers("a").is_empty());
}

/// A trigger runs with whatever the application does later.
#[test]
fn triggers_in_a_backup_need_the_flag() {
    let mut w = world("triggers");
    w.open("a")
        .execute_batch(
            "CREATE TRIGGER t AFTER INSERT ON notes BEGIN UPDATE notes SET v = 'by trigger'; END",
        )
        .unwrap();
    let warning = w.backup("a", 1).unwrap().warning.unwrap();
    assert!(warning.contains("--allow-routines"), "{warning}");
    w.write("a", "a-new");
    let request = request_for("a-1.sqlite").forced(true);
    let err = w.restore(&request).unwrap_err().to_string();
    assert!(err.contains("--allow-routines"), "{err}");
    assert_eq!(w.note("a"), "a-new");
    assert!(w.leftovers("a").is_empty());
    w.settings.routines = true;
    assert!(w.restore(&request).unwrap().routines);
    assert_eq!(w.note("a"), "a-old");
}

#[test]
fn a_tenant_without_a_file_gets_the_backup_as_its_file() {
    let w = world("missing");
    w.backup("a", 1).unwrap();
    let live = w.live("a");
    std::fs::remove_file(&live).unwrap();
    let wal = PathBuf::from(format!("{}-wal", live.display()));
    std::fs::write(&wal, b"left over").unwrap();
    assert!(
        w.restore(&request_for("a-1.sqlite")).is_err(),
        "a log of the lost file"
    );
    assert!(!live.exists());
    std::fs::remove_file(&wal).unwrap();
    assert!(w.backup("a", 2).is_err(), "nothing to back up");
    assert!(!live.exists(), "and no empty database was made");
    w.restore(&request_for("a-1.sqlite")).unwrap();
    assert_eq!(w.note("a"), "a-old");
}

#[test]
fn the_guards_are_those_of_a_mysql_restore() {
    let w = world("guards");
    w.backup("a", 1).unwrap();
    w.write("a", "a-new");
    let unconfirmed = RestoreRequest::new("a", "a-1.sqlite").backup(None);
    let err = w.restore(&unconfirmed).unwrap_err();
    assert!(matches!(err, BackupError::ConfirmationRequired(_)), "{err}");
    let active = admin(TenantStatus::Active);
    let run = |request: &RestoreRequest<'_>| block_on(w.backups().restore(&active, request));
    let err = run(&request_for("a-1.sqlite")).unwrap_err();
    assert!(matches!(err, BackupError::TenantActive(_)), "{err}");
    let err = run(&request_for("a-1.sqlite").live(true)).unwrap_err();
    assert!(matches!(err, BackupError::LiveNeedsBackup), "{err}");
    // A backup that cannot be made stops the restore: its name is taken.
    let taken = request_for("a-1.sqlite").backup(backup_at(1));
    let err = w.restore(&taken).unwrap_err();
    assert!(
        matches!(err, BackupError::PreRestoreBackupFailed(_)),
        "{err}"
    );
    assert_eq!(w.note("a"), "a-new");
    run(&request_for("a-1.sqlite").live(true).backup(backup_at(2))).unwrap();
    assert_eq!(w.note("a"), "a-old");
}

#[test]
fn a_stopped_run_writes_nothing() {
    let w = world("stopped");
    w.backup("a", 1).unwrap();
    w.write("a", "a-new");
    w.stop.stop();
    assert!(matches!(w.backup("a", 2), Err(BackupError::Cancelled)));
    let err = w.restore(&request_for("a-1.sqlite")).unwrap_err();
    assert!(matches!(err, BackupError::Cancelled), "{err}");
    assert_eq!(w.note("a"), "a-new");
    assert_eq!(listing(&w.folders.backups(&id("a"))).len(), 2);
}

#[test]
fn one_directory_for_all_backups_still_works() {
    let mut w = world("directory");
    let all = w.base.join("all-backups");
    w.location = BackupLocation::Directory(all.clone());
    assert!(
        w.backup("a", 1).is_err(),
        "a configured directory is never created"
    );
    std::fs::create_dir(&all).unwrap();
    assert_eq!(w.backup("a", 1).unwrap().file, all.join("a-1.sqlite"));
    w.write("a", "a-new");
    w.restore(&request_for("a-1.sqlite")).unwrap();
    assert_eq!(w.note("a"), "a-old");
    assert!(!w.folders.backups(&id("a")).exists());
}

struct Due;
impl DeletionSchedule for Due {
    fn schedule<'a>(&'a self, _: &'a TenantId, _: u64) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn cancel<'a>(&'a self, _: &'a TenantId) -> BoxFuture<'a, BackendResult<()>> {
        Box::pin(async { Ok(()) })
    }
    fn due(&self, purge_after: u64) -> BoxFuture<'_, BackendResult<Vec<ScheduledDeletion>>> {
        let id = id("a");
        Box::pin(async move { Ok(vec![ScheduledDeletion { id, purge_after }]) })
    }
}

/// Drops the tenant's database file as an application does, after the last field has run. Nothing in
/// the crate deletes files.
struct Dropping<'a>(Admin, &'a Path, AtomicUsize, &'a (dyn Fn() + Sync));
impl laravel_rust_tenancy_pro::ops::admin::TenantAdmin for Dropping<'_> {
    fn central_database(&self) -> &str {
        self.0.central_database()
    }
    fn list(
        &self,
    ) -> BoxFuture<'_, BackendResult<Vec<laravel_rust_tenancy_pro::ops::admin::TenantSummary>>>
    {
        self.0.list()
    }
    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, BackendResult<Option<laravel_rust_tenancy_pro::ops::admin::TenantSummary>>>
    {
        self.0.find(id)
    }
    fn drop_tenant<'a>(
        &'a self,
        _: &'a TenantId,
        _: &'a DatabaseName,
    ) -> BoxFuture<'a, BackendResult<bool>> {
        self.2.fetch_add(1, Ordering::Relaxed);
        (self.3)();
        let gone = std::fs::remove_file(self.1);
        Box::pin(async move {
            gone.map(|()| true)
                .map_err(|e| BackendError::new(e.to_string()))
        })
    }
}

#[test]
fn a_due_tenant_is_dropped_only_after_its_backup_which_stays() {
    let w = world("purge");
    let live = w.live("a");
    let files = w.folders.files(&id("a"));
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("upload.txt"), b"kept").unwrap();
    // Somebody restores or backs up the tenant while it is dropped.
    let meanwhile = std::sync::Mutex::new(Vec::new());
    let interfere = || {
        let restored = w.restore(&request_for("a-6.sqlite")).map(drop);
        let saved = w.backup("a", 7).map(drop);
        meanwhile.lock().unwrap().extend([restored, saved]);
    };
    let admin = Dropping(suspended(), &live, AtomicUsize::new(0), &interfere);
    let purge = |at: u64| {
        let hook = BackupTenantBeforeDrop::new(w.backups(), at);
        let hook: &dyn BeforeDrop = &hook;
        block_on(purge_due(&admin, &Due, hook, at, true)).unwrap()
    };
    // The backup's name is taken, so the backup fails and the tenant stays, free for others.
    let backups = w.folders.backups(&id("a"));
    std::fs::create_dir_all(&backups).unwrap();
    std::fs::write(backups.join("a-5.sqlite"), b"").unwrap();
    assert!(purge(5)[0].failed());
    assert_eq!(admin.2.load(Ordering::Relaxed), 0);
    assert_eq!(w.note("a"), "a-old");
    drop(w.backup("a", 4).expect("the lock is free again"));

    let entries = purge(6);
    assert!(
        matches!(&entries[0].outcome, PurgeOutcome::Purged(Some(_))),
        "{entries:?}"
    );
    assert!(!live.exists());
    let refused = meanwhile.lock().unwrap();
    assert_eq!(refused.len(), 2);
    for outcome in refused.iter() {
        assert!(
            matches!(outcome, Err(BackupError::Busy(_))),
            "the purge holds the lock until the drop is done: {outcome:?}"
        );
    }
    let copy = Connection::open(backups.join("a-6.sqlite")).unwrap();
    assert_eq!(note(&copy), "a-old");
    assert!(files.join("upload.txt").exists());
    assert_eq!(w.note("b"), "b-old");
}

/// Two databases can differ in the case of their names only (SQLite files on Linux, PostgreSQL).
#[test]
fn the_backup_before_a_drop_must_be_of_that_very_database() {
    let w = world("exact");
    let before = |database: &str, at: u64| {
        let hook = BackupTenantBeforeDrop::new(w.backups(), at);
        let name = DatabaseName::new(database).unwrap();
        let note = block_on(hook.before_drop(&id("a"), &name));
        note.map_err(|e| e.to_string())
    };
    let err = before("Tenant_A", 1).unwrap_err();
    assert!(err.contains("another database"), "{err}");
    let note = before("tenant_a", 2).unwrap().unwrap();
    assert!(note.contains("a-2.sqlite"), "{note}");
}

/// The report of a purge is the last word on a tenant, so it says what its backup lacks.
#[test]
fn a_mysql_purge_without_the_routines_setting_says_so() {
    let mut w = world("mysql-note");
    w.engine = BackupEngine::MySql;
    for routines in [false, true] {
        w.settings.routines = routines;
        let hook = BackupTenantBeforeDrop::new(w.backups(), 1 + u64::from(routines));
        let database = DatabaseName::new("tenant_a").unwrap();
        let note = block_on(hook.before_drop(&id("a"), &database)).unwrap();
        let warned = note.unwrap().contains("TENANCY_PRO_BACKUP_ROUTINES");
        assert_eq!(warned, !routines);
    }
}
