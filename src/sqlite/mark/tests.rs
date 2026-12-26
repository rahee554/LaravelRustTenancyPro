use super::*;

const TABLE: &str = "CREATE TABLE tenancy_identity (id BIGINT PRIMARY KEY, tenant_id VARCHAR(64));";
const PARTS: [&str; 3] = ["", "-wal", "-shm"];

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        // Every byte that means something in a URI and that a Windows name can hold.
        let dir =
            std::env::temp_dir().join(format!("tp mark %41 #é&{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, sql: &str) -> PathBuf {
        let path = self.0.join(name);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(sql).unwrap();
        path
    }

    fn names(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.0).unwrap();
        let mut names: Vec<_> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// The files a killed process left: the table is in the database, its row only in the log.
    fn killed(&self) -> PathBuf {
        let live = self.file("live", &format!("PRAGMA journal_mode = WAL; {TABLE}"));
        let writer = Connection::open(&live).unwrap();
        writer
            .execute_batch(
                "PRAGMA wal_autocheckpoint = 0; INSERT INTO tenancy_identity VALUES (1, 'acme');",
            )
            .unwrap();
        let left = self.0.join("left");
        std::fs::copy(&live, &left).unwrap();
        std::fs::copy(beside(&live, "-wal"), beside(&left, "-wal")).unwrap();
        assert!(beside(&left, "-wal").metadata().unwrap().len() > 0);
        left
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn id(text: &str) -> TenantId {
    TenantId::new(text).unwrap()
}

fn bytes(path: &Path, parts: &[&str]) -> Vec<Option<Vec<u8>>> {
    let read = |part: &&str| std::fs::read(beside(path, part)).ok();
    parts.iter().map(read).collect()
}

#[test]
fn a_mark_that_is_only_in_the_log_is_read_and_the_files_stay_as_they_were() {
    let dir = Dir::new("log");
    let left = dir.killed();
    let alone = dir.0.join("alone");
    std::fs::copy(&left, &alone).unwrap();
    assert_eq!(
        read(&alone, &id("acme"), Index::Keep),
        Ok(MarkState::Missing),
        "without the log there is no mark"
    );

    // An index that belongs to nothing, as after a crash.
    std::fs::write(beside(&left, "-shm"), b"index").unwrap();
    let before = bytes(&left, &PARTS);
    assert_eq!(read(&left, &id("acme"), Index::Keep), Ok(MarkState::Own));
    let other = MarkState::Other(Some(id("acme")));
    assert_eq!(read(&left, &id("beta"), Index::Keep), Ok(other));
    assert_eq!(bytes(&left, &PARTS), before);

    // The index may be made again; the data and the log may not change.
    assert_eq!(read(&left, &id("acme"), Index::Renew), Ok(MarkState::Own));
    assert_eq!(bytes(&left, &PARTS[..2]), before[..2]);
}

#[test]
fn a_log_without_an_index_is_read_and_stays() {
    for index in [Index::Keep, Index::Renew] {
        let dir = Dir::new(&format!("no-index-{index:?}"));
        let left = dir.killed();
        let before = bytes(&left, &PARTS[..2]);
        assert_eq!(read(&left, &id("acme"), index), Ok(MarkState::Own));
        assert_eq!(bytes(&left, &PARTS[..2]), before, "{index:?}");
    }
}

#[test]
fn a_database_that_nobody_has_open_gets_no_file_beside_it() {
    for mode in ["WAL", "DELETE"] {
        let dir = Dir::new(mode);
        let row = "INSERT INTO tenancy_identity VALUES (1, 'acme');";
        let path = dir.file("db", &format!("PRAGMA journal_mode = {mode}; {TABLE}{row}"));
        assert_eq!(dir.names(), ["db"]);
        let before = bytes(&path, &PARTS);
        for index in [Index::Keep, Index::Renew] {
            assert_eq!(read(&path, &id("acme"), index), Ok(MarkState::Own));
            assert_eq!(dir.names(), ["db"], "{mode} {index:?}");
        }
        assert_eq!(bytes(&path, &PARTS), before);
    }
}

#[test]
fn what_is_no_database_a_locked_one_and_an_empty_one_are_told_apart() {
    let dir = Dir::new("kinds");
    let path = dir.0.join("db");
    let state = |path: &Path| read(path, &id("acme"), Index::Keep);
    assert_eq!(state(&path), Ok(MarkState::NoDatabase), "no file");
    std::fs::write(&path, b"").unwrap();
    assert_eq!(state(&path), Ok(MarkState::Missing), "nothing in it");
    let mut damaged = MAGIC.to_vec();
    damaged.resize(4096, b'x');
    for wrong in [&b"data"[..], &[b'x'; 4096]] {
        for part in PARTS {
            std::fs::write(beside(&path, part), wrong).unwrap();
        }
        assert_eq!(state(&path), Ok(MarkState::NoDatabase));
        let kept = bytes(&path, &PARTS);
        assert!(kept.iter().all(|now| now.as_deref() == Some(wrong)));
    }
    // One that only starts like a database, with a log like that.
    for part in PARTS {
        std::fs::write(beside(&path, part), &damaged).unwrap();
    }
    assert_eq!(state(&path), Err(IdentityError::Unavailable), "not told");
    let kept = bytes(&path, &PARTS);
    assert!(kept.iter().all(|now| now.as_ref() == Some(&damaged)));
    let renewed = read(&path, &id("acme"), Index::Renew);
    assert_eq!(renewed, Ok(MarkState::NoDatabase));
    assert_eq!(bytes(&path, &PARTS[..2]), kept[..2]);
    let locked = dir.file("locked", TABLE);
    let holder = Connection::open(&locked).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    assert_eq!(state(&locked), Err(IdentityError::Unavailable));
}

/// The copy of a backup gets the tenant's mark, whatever it brought. Nothing in it runs.
#[test]
fn a_copy_is_marked_for_the_tenant_and_a_foreign_one_only_with_force() {
    let dir = Dir::new("stamp");
    let trap = "CREATE TABLE ran (x); \
                CREATE TRIGGER trap AFTER INSERT ON tenancy_identity BEGIN \
                INSERT INTO ran VALUES (1); END; \
                CREATE TRIGGER gone AFTER DELETE ON tenancy_identity BEGIN \
                INSERT INTO ran VALUES (2); END;";
    let row =
        |id: i64, owner: &str| format!("INSERT INTO tenancy_identity VALUES ({id}, '{owner}');");
    let kinds = [
        (String::new(), false),
        (format!("{TABLE}{}{trap}", row(1, "acme")), false),
        (format!("{TABLE}{}{trap}", row(1, "beta")), true),
        (format!("{TABLE}{}", row(2, "beta")), true),
    ];
    for (n, (sql, foreign)) in kinds.iter().enumerate() {
        let path = dir.file(&format!("copy{n}"), &format!("CREATE TABLE t (x); {sql}"));
        if *foreign {
            let before = bytes(&path, &PARTS);
            let refused = stamp(&path, &id("acme"), false).unwrap_err().to_string();
            assert!(refused.contains("another tenant's"), "{refused}");
            assert_eq!(bytes(&path, &PARTS), before);
        }
        stamp(&path, &id("acme"), *foreign).unwrap();
        assert_eq!(read(&path, &id("acme"), Index::Keep), Ok(MarkState::Own));
        let conn = Connection::open(&path).unwrap();
        let ran = conn.query_row("SELECT count(*) FROM ran", [], |r| r.get::<_, i64>(0));
        assert_eq!(ran.unwrap_or(0), 0, "no trigger ran");
    }
    let view = dir.file(
        "view",
        "CREATE VIEW tenancy_identity AS SELECT 1 AS id, 'acme' AS tenant_id;",
    );
    stamp(&view, &id("acme"), true).unwrap_err();
}
