//! BACKUP-001 live round trip: `backup_tenant` then `restore_tenant` with the real `mysqldump`
//! and `mysql` against a disposable database.
//!
//! Ignored by default. To run it, put `mysqldump` and `mysql` on `PATH`, and run
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host/database cargo test --features mysql --test backup_live -- --ignored`.
//! with a login of a throw-away server that may create databases. A restore empties the database it
//! goes into, so each test makes and drops one of its own (`tp_backup_live_*`); the one in the URL is
//! only connected to.
//!
//! On its database a tenant's login needs: SELECT, INSERT, CREATE, DROP, ALTER, INDEX, LOCK TABLES and
//! SHOW VIEW (what `mysqldump --single-transaction --skip-routines --skip-triggers --skip-events`
//! reads and what the dump writes back; routines, triggers and events are off by default, owner
//! decision Q-0008). The backup passes `--set-gtid-purged=OFF`, so a GTID server writes no
//! `SET @@GLOBAL.GTID_PURGED`, which the restore scanner would refuse.

mod backup_common;

use std::collections::BTreeMap;
use std::fs::File;

use backup_common::*;
use laravel_rust_tenancy_pro::ops::backup::{
    BackupError, BackupSettings, ProcessRunner, SystemRunner, ToolIo, backup_tenant,
};
use laravel_rust_tenancy_pro::ops::restore::{PreRestoreBackup, restore_command, restore_tenant};
use laravel_rust_tenancy_pro::{DatabaseName, Secret, TenantDatabase, TenantStatus};

/// `mysql://user:password@host/database` into a tenant database.
fn parse(url: &str) -> TenantDatabase {
    let rest = url.strip_prefix("mysql://").expect("a mysql:// URL");
    let (login, target) = rest.rsplit_once('@').expect("user:password@host/database");
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    let (host, name) = target.split_once('/').expect("host/database");
    // `host:port` is fine: the tools split it with `TenantDatabase::endpoint` (SEC-M3).
    TenantDatabase {
        host: host.to_owned(),
        name: DatabaseName::new(name).expect("a plain database name"),
        username: user.to_owned(),
        password: Secret::new(password),
        engine: None,
    }
}

/// Runs `sql` through the client against the tenant's database and returns what it printed.
fn query(
    db: &TenantDatabase,
    settings: &BackupSettings,
    dir: &std::path::Path,
    sql: &str,
) -> String {
    let command = restore_command(settings, db).unwrap();
    let input = dir.join("query.txt");
    let output = dir.join("answer.txt");
    std::fs::write(&input, sql).unwrap();
    let io = ToolIo {
        stdin: Some(File::open(&input).unwrap()),
        stdout: Some(File::create(&output).unwrap()),
    };
    let out = block_on(SystemRunner.run(&command, io)).unwrap();
    assert!(out.success, "{out:?}");
    std::fs::read_to_string(&output).unwrap()
}

/// A new, empty database of this test's own on the server of `TENANCY_PRO_TEST_MYSQL_URL`. Dropped at
/// the end, also of a failed test.
struct Own {
    server: TenantDatabase,
    db: TenantDatabase,
    dir: std::path::PathBuf,
}

impl Own {
    fn new(name: &str) -> Self {
        let url = std::env::var("TENANCY_PRO_TEST_MYSQL_URL").expect(
            "set TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host/database to run this test",
        );
        let server = parse(&url);
        let mut db = server.clone();
        db.name = DatabaseName::new(name).unwrap();
        let own = Self {
            server,
            db,
            dir: dir(&format!("{name}-sql")),
        };
        own.on_server(&format!(
            "DROP DATABASE IF EXISTS {name}; CREATE DATABASE {name};"
        ));
        own
    }

    fn on_server(&self, sql: &str) {
        query(
            &self.server,
            &BackupSettings::new(&self.dir),
            &self.dir,
            sql,
        );
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        self.on_server(&format!(
            "DROP DATABASE IF EXISTS {};",
            self.db.name.as_str()
        ));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
#[ignore = "needs live MySQL"]
fn backup_then_restore_round_trips_a_tenant_database() {
    let own = Own::new("tp_backup_live_round_trip");
    let db = own.db.clone();
    let name = db.name.as_str().to_owned();
    let password = db.password.expose().to_owned();
    let dir = dir("live");
    let settings = BackupSettings::new(&dir);
    let backend = Backend(vec!["live"]);
    let connections = Connections(BTreeMap::from([("live", db.clone())]));
    let admin = Admin::with(&[("live", &name, TenantStatus::Suspended)]);

    // Seed through the real client: a mysqldump-shaped file for this database.
    let seed = format!(
        "CREATE DATABASE /*!32312 IF NOT EXISTS*/ `{name}`;\nUSE `{name}`;\n\
         DROP TABLE IF EXISTS `af_round_trip`;\n\
         CREATE TABLE `af_round_trip` (`id` int NOT NULL, `label` varchar(64) DEFAULT NULL, PRIMARY KEY (`id`));\n\
         INSERT INTO `af_round_trip` VALUES (1,'round-trip-marker'),(2,NULL),(3,'zażółć gęślą 🙂');\n\
         -- Host: x    Database: {name}\n{TRAILER}"
    );
    std::fs::write(dir.join("seed.sql"), seed).unwrap();
    block_on(restore_tenant(
        &backend,
        &connections,
        &admin,
        &SystemRunner,
        &settings,
        &request("live", "seed.sql"),
    ))
    .expect("seeding restore");

    let report = block_on(backup_tenant(
        &backend,
        &connections,
        &SystemRunner,
        &settings,
        "live",
        1,
    ))
    .expect("backup");
    let dump = std::fs::read_to_string(&report.file).unwrap();
    assert!(dump.contains("round-trip-marker") && dump.contains("-- Dump completed"));
    assert!(!dump.contains(&password) || password.is_empty());
    assert_eq!(
        std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".partial")
            })
            .count(),
        0
    );

    // Wipe the table, restore from the backup, and read the rows back. A table made since goes.
    query(
        &db,
        &settings,
        &dir,
        "DROP TABLE `af_round_trip`; CREATE TABLE `af_later` (`id` int);",
    );
    let file = report
        .file
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    // A view keeps the character set of the client that made it, and the restore checks refuse this
    // one: the backup made first could not bring it back, so nothing is changed.
    query(
        &db,
        &settings,
        &dir,
        "CREATE TABLE `af``tick` (`id` int); SET NAMES latin1; \
         CREATE VIEW `af_latin` AS SELECT 1 AS `one`;",
    );
    let first = request("live", &file).backup(Some(PreRestoreBackup {
        routines: false,
        unix_secs: 3,
    }));
    let refused = block_on(restore_tenant(
        &backend,
        &connections,
        &admin,
        &SystemRunner,
        &settings,
        &first,
    ))
    .unwrap_err();
    assert!(
        matches!(&refused, BackupError::PreRestoreBackupFailed(why) if why.contains("restored itself")),
        "{refused}"
    );
    let tables = query(&db, &settings, &dir, "SHOW TABLES;");
    assert!(
        tables.contains("af_later") && tables.contains("af`tick"),
        "{tables}"
    );
    // Without that backup it goes, name and all.
    block_on(restore_tenant(
        &backend,
        &connections,
        &admin,
        &SystemRunner,
        &settings,
        &request("live", &file),
    ))
    .expect("restores without a backup");
    let tables = query(&db, &settings, &dir, "SHOW TABLES;");
    assert!(
        ["af_later", "tick", "af_latin"]
            .iter()
            .all(|gone| !tables.contains(gone)),
        "{tables}"
    );
    query(&db, &settings, &dir, "CREATE TABLE `af_later` (`id` int);");
    // This time with the pre-restore backup, as the console runs it.
    let with_backup = request("live", &file).backup(Some(PreRestoreBackup {
        routines: false,
        unix_secs: 2,
    }));
    let restored = block_on(restore_tenant(
        &backend,
        &connections,
        &admin,
        &SystemRunner,
        &settings,
        &with_backup,
    ))
    .expect("restoring a real mysqldump file must pass the scanner");
    assert!(restored.pre_restore_backup.is_some_and(|p| p.is_file()));
    let rows = query(
        &db,
        &settings,
        &dir,
        "SELECT id, label FROM `af_round_trip` ORDER BY id;",
    );
    assert!(rows.contains("1\tround-trip-marker"), "{rows}");
    assert!(rows.contains("2\tNULL"), "{rows}");
    assert!(
        rows.contains("3\tzażółć gęślą 🙂"),
        "utf8mb4 survives: {rows}"
    );
    let tables = query(&db, &settings, &dir, "SHOW TABLES;");
    assert!(!tables.contains("af_later"), "{tables}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A dump that is refused never reaches the client, so the tenant's data is untouched: the drop
/// order is "scan the whole file, then run it", never "run until a bad statement".
#[test]
#[ignore = "needs live MySQL"]
fn a_refused_dump_changes_nothing_in_the_database() {
    let own = Own::new("tp_backup_live_refused");
    let db = own.db.clone();
    let name = db.name.as_str().to_owned();
    let dir = dir("live-hostile");
    let settings = BackupSettings::new(&dir);
    let backend = Backend(vec!["live"]);
    let connections = Connections(BTreeMap::from([("live", db.clone())]));
    let admin = Admin::with(&[("live", &name, TenantStatus::Suspended)]);
    query(
        &db,
        &settings,
        &dir,
        "DROP TABLE IF EXISTS `af_hostile`; CREATE TABLE `af_hostile` (`id` int); INSERT INTO `af_hostile` VALUES (7);",
    );
    // The first statements are fine and would drop the table; a later one is not allowed.
    let hostile = [
        ("grant.sql", "GRANT ALL ON *.* TO 'x'@'%';".to_owned()),
        ("use.sql", "USE `mysql`;".to_owned()),
        (
            "db.sql",
            "CREATE EVENT e ON SCHEDULE EVERY 1 DAY DO DROP DATABASE other;".to_owned(),
        ),
        ("gbk.sql", "SET NAMES gbk;".to_owned()),
    ];
    for (file, bad) in hostile {
        let text = format!(
            "USE `{name}`;\nDROP TABLE IF EXISTS `af_hostile`;\n{bad}\n-- Host: x    Database: {name}\n{TRAILER}"
        );
        std::fs::write(dir.join(file), text).unwrap();
        for force in [false, true] {
            let result = block_on(restore_tenant(
                &backend,
                &connections,
                &admin,
                &SystemRunner,
                &settings,
                &request("live", file).forced(force),
            ));
            assert!(result.is_err(), "{file} force={force} must be refused");
        }
    }
    let rows = query(&db, &settings, &dir, "SELECT id FROM `af_hostile`;");
    assert!(
        rows.contains('7'),
        "the table survived every refused restore: {rows}"
    );
    query(&db, &settings, &dir, "DROP TABLE `af_hostile`;");
    let _ = std::fs::remove_dir_all(&dir);
}

/// With the routine opt-in on both sides, what the real `mysqldump` writes for a trigger, a
/// procedure, a function and an event passes the scanner and the client recreates all four.
#[test]
#[ignore = "needs live MySQL"]
fn a_backup_with_routines_round_trips() {
    let own = Own::new("tp_backup_live_routines");
    let db = own.db.clone();
    let name = db.name.as_str().to_owned();
    let dir = dir("live-routines");
    let mut settings = BackupSettings::new(&dir);
    settings.routines = true;
    let backend = Backend(vec!["live"]);
    let connections = Connections(BTreeMap::from([("live", db.clone())]));
    let admin = Admin::with(&[("live", &name, TenantStatus::Suspended)]);
    let drop = "DROP TABLE IF EXISTS `af_routines`; DROP PROCEDURE IF EXISTS af_p; \
                DROP FUNCTION IF EXISTS af_f; DROP EVENT IF EXISTS af_e;\n";
    // The server stores the creating client's character set with each routine, and the restore check
    // accepts only the utf8 family. A MySQL 8 client gets the server's default from a MariaDB server
    // that does not know its collation, so the set is named here.
    let create = "SET NAMES utf8mb4;\n\
        CREATE TABLE `af_routines` (`id` int, `label` varchar(32));\n\
        DELIMITER ;;\n\
        CREATE TRIGGER af_t BEFORE INSERT ON af_routines FOR EACH ROW BEGIN SET NEW.label = 'from-trigger'; END ;;\n\
        CREATE PROCEDURE af_p() BEGIN SELECT 'from-procedure'; SELECT 2; END ;;\n\
        CREATE FUNCTION af_f(x int) RETURNS int DETERMINISTIC RETURN x + 41 ;;\n\
        CREATE EVENT af_e ON SCHEDULE EVERY 1 YEAR DISABLE DO DELETE FROM af_routines WHERE id < 0 ;;\n\
        DELIMITER ;\n";
    query(&db, &settings, &dir, &format!("{drop}{create}"));
    let report = block_on(backup_tenant(
        &backend,
        &connections,
        &SystemRunner,
        &settings,
        "live",
        1,
    ))
    .expect("backup");
    let dump = std::fs::read_to_string(&report.file).unwrap();
    assert!(dump.contains("af_t") && dump.contains("af_p") && dump.contains("af_e"));
    query(&db, &settings, &dir, drop);
    let file = report.file.file_name().unwrap().to_str().unwrap();
    block_on(restore_tenant(
        &backend,
        &connections,
        &admin,
        &SystemRunner,
        &settings,
        &request("live", file),
    ))
    .expect("restoring a real mysqldump file with routines must pass the scanner");
    let got = query(
        &db,
        &settings,
        &dir,
        "INSERT INTO af_routines (id) VALUES (1); SELECT label FROM af_routines; CALL af_p(); \
         SELECT af_f(1); SELECT event_name FROM information_schema.events WHERE event_schema = DATABASE();",
    );
    for want in ["from-trigger", "from-procedure", "42", "af_e"] {
        assert!(got.contains(want), "{want}: {got}");
    }
    query(&db, &settings, &dir, drop);
    let _ = std::fs::remove_dir_all(&dir);
}
