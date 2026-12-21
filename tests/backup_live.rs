//! BACKUP-001 live round trip: `backup_tenant` then `restore_tenant` with the real `mysqldump`
//! and `mysql` against a disposable database.
//!
//! Ignored by default. To run it, create an empty throw-away database and a login that owns it, put
//! `mysqldump` and `mysql` on `PATH`, and run
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host/database cargo test --features mysql --test backup_live -- --ignored`.
//! The URL has no port (the tools are called with `--host` only). Never point it at real data:
//! the test drops and recreates the tables `af_round_trip` and `af_hostile` in that database.
//!
//! The login needs, on that database: SELECT, INSERT, CREATE, DROP, ALTER, INDEX, LOCK TABLES,
//! TRIGGER, EVENT, CREATE ROUTINE, ALTER ROUTINE and SHOW VIEW (what `mysqldump --single-transaction
//! --routines --triggers --events` reads and what the dump writes back). A server with GTIDs on
//! makes `mysqldump` write `SET @@GLOBAL.GTID_PURGED`, which the restore scanner refuses on purpose.

mod backup_common;

use std::collections::BTreeMap;
use std::fs::File;

use backup_common::*;
use laravel_rust_tenancy_pro::ops::backup::{
    BackupSettings, ProcessRunner, SystemRunner, ToolIo, backup_tenant,
};
use laravel_rust_tenancy_pro::ops::restore::{restore_command, restore_tenant};
use laravel_rust_tenancy_pro::{DatabaseName, Secret, TenantDatabase};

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

#[test]
#[ignore = "needs live MySQL"]
fn backup_then_restore_round_trips_a_tenant_database() {
    let Ok(url) = std::env::var("TENANCY_PRO_TEST_MYSQL_URL") else {
        panic!(
            "set TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host/database to run this test"
        );
    };
    let db = parse(&url);
    let name = db.name.as_str().to_owned();
    let password = db.password.expose().to_owned();
    let dir = dir("live");
    let settings = BackupSettings::new(&dir);
    let backend = Backend(vec!["live"]);
    let connections = Connections(BTreeMap::from([("live", db.clone())]));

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
        &SystemRunner,
        &settings,
        "live",
        "seed.sql",
        false,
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

    // Wipe the table, restore from the backup, and read the rows back.
    query(&db, &settings, &dir, "DROP TABLE `af_round_trip`;");
    let file = report
        .file
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    block_on(restore_tenant(
        &backend,
        &connections,
        &SystemRunner,
        &settings,
        "live",
        &file,
        false,
    ))
    .expect("restoring a real mysqldump file must pass the scanner");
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
    query(&db, &settings, &dir, "DROP TABLE `af_round_trip`;");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A dump that is refused never reaches the client, so the tenant's data is untouched: the drop
/// order is "scan the whole file, then run it", never "run until a bad statement".
#[test]
#[ignore = "needs live MySQL"]
fn a_refused_dump_changes_nothing_in_the_database() {
    let Ok(url) = std::env::var("TENANCY_PRO_TEST_MYSQL_URL") else {
        panic!(
            "set TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host/database to run this test"
        );
    };
    let db = parse(&url);
    let name = db.name.as_str().to_owned();
    let dir = dir("live-hostile");
    let settings = BackupSettings::new(&dir);
    let backend = Backend(vec!["live"]);
    let connections = Connections(BTreeMap::from([("live", db.clone())]));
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
                &SystemRunner,
                &settings,
                "live",
                file,
                force,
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
