use std::path::PathBuf;

use super::*;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tp-copy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // `open` refuses a link anywhere in the path, and a temp directory can be reached by one.
        Self(dir.canonicalize().unwrap())
    }

    /// A database with one table of `rows` rows that all hold `value`.
    fn database(&self, name: &str, value: &str, rows: u32, pragmas: &str) -> PathBuf {
        let path = self.0.join(name);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&format!(
            "{pragmas} CREATE TABLE t (v TEXT); \
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {rows}) \
             INSERT INTO t SELECT '{value}' FROM n;"
        ))
        .unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `(rows, distinct values, one value)` as this connection sees them.
fn seen(conn: &Connection) -> (i64, i64, String) {
    conn.query_row(
        "SELECT count(*), count(DISTINCT v), max(v) FROM t",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

#[test]
fn a_save_holds_what_is_still_in_the_write_ahead_log() {
    let dir = Dir::new("wal");
    let live = dir.database("live", "old", 3, "PRAGMA journal_mode = WAL;");
    let writer = Connection::open(&live).unwrap();
    writer
        .execute_batch("PRAGMA wal_autocheckpoint = 0; UPDATE t SET v = 'new';")
        .unwrap();
    assert!(dir.0.join("live-wal").metadata().unwrap().len() > 0);
    let copy = dir.0.join("copy");
    std::fs::write(&copy, b"").unwrap();
    save(&live, &copy, &Cancel::never()).unwrap();
    assert!(!dir.0.join("copy-wal").exists(), "complete in itself");
    let mode: String = pragma(&Connection::open(&copy).unwrap(), "PRAGMA journal_mode").unwrap();
    assert_eq!(mode, "delete");
    assert_eq!(
        seen(&Connection::open(&copy).unwrap()),
        (3, 1, "new".into())
    );
}

#[test]
fn a_load_is_seen_by_a_connection_that_stayed_open() {
    let dir = Dir::new("open");
    for (name, pragmas) in [("rollback", ""), ("wal", "PRAGMA journal_mode = WAL;")] {
        let live = dir.database(name, "current", 500, pragmas);
        let from = dir.database(&format!("{name}-from"), "earlier", 20, "");
        let app = Connection::open(&live).unwrap();
        assert_eq!(seen(&app), (500, 1, "current".into()));
        load(&from, &live, &Cancel::never()).unwrap();
        assert_eq!(seen(&app), (20, 1, "earlier".into()), "{name}");
        app.execute_batch("INSERT INTO t VALUES ('later')").unwrap();
        assert_eq!(seen(&Connection::open(&live).unwrap()).0, 21, "{name}");
    }
}

#[test]
fn a_load_works_with_another_page_size() {
    let dir = Dir::new("pages");
    for (name, mode) in [("a", "DELETE"), ("b", "WAL")] {
        let pragmas = format!("PRAGMA page_size = 4096; PRAGMA journal_mode = {mode};");
        let live = dir.database(name, "current", 50, &pragmas);
        let from = dir.database(
            &format!("{name}-from"),
            "earlier",
            5,
            "PRAGMA page_size = 8192;",
        );
        load(&from, &live, &Cancel::never()).unwrap();
        let conn = Connection::open(&live).unwrap();
        assert_eq!(seen(&conn), (5, 1, "earlier".into()));
        let now: String = pragma(&conn, "PRAGMA journal_mode").unwrap();
        assert!(now.eq_ignore_ascii_case(mode), "{now}");
    }
}

#[test]
fn a_load_that_is_stopped_half_way_changes_nothing() {
    let dir = Dir::new("stopped");
    let live = dir.database("live", "current", 10, "");
    // More than one step of pages, so the stop comes after the first pages were written.
    let from = dir.database("from", &"earlier".repeat(100), 30_000, "");
    assert!(from.metadata().unwrap().len() > 4096 * PAGES as u64);
    let cancel = Cancel::after(2);
    let err = load(&from, &live, &cancel).unwrap_err();
    assert!(matches!(err, BackupError::Cancelled), "{err}");
    assert_eq!(
        seen(&Connection::open(&live).unwrap()),
        (10, 1, "current".into())
    );
    check(&live).unwrap();
}

#[test]
fn a_file_that_is_no_sound_database_is_refused() {
    let dir = Dir::new("bad");
    let text = dir.0.join("text");
    std::fs::write(
        &text,
        "not a database, but long enough to be read as one ".repeat(100),
    )
    .unwrap();
    let cut = dir.database("cut", "value", 5000, "");
    let whole = std::fs::read(&cut).unwrap();
    std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
    let damaged = dir.database("damaged", "value", 5000, "");
    let mut bytes = std::fs::read(&damaged).unwrap();
    bytes[8192..12288].fill(0x5a);
    std::fs::write(&damaged, bytes).unwrap();
    for path in [&text, &cut, &damaged] {
        let err = check(path).unwrap_err();
        assert!(
            matches!(err, BackupError::DamagedBackup(_)),
            "{path:?}: {err}"
        );
    }
    let missing = dir.0.join("missing");
    assert!(
        check(&missing).is_err() && !missing.exists(),
        "never created"
    );
}

/// As a connection that closes the write-ahead log: nobody else can open the file for a moment.
#[test]
fn a_save_waits_for_a_database_that_is_locked_for_a_moment() {
    let dir = Dir::new("locked");
    let live = dir.database("live", "v", 3, "PRAGMA journal_mode = WAL;");
    let holder = Connection::open(&live).unwrap();
    holder
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE; UPDATE t SET v = 'held';")
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(900));
        drop(holder);
    });
    let copy = dir.0.join("copy");
    std::fs::write(&copy, b"").unwrap();
    save(&live, &copy, &Cancel::never()).unwrap();
    release.join().unwrap();
    assert_eq!(
        seen(&Connection::open(&copy).unwrap()),
        (3, 1, "held".into())
    );
}
