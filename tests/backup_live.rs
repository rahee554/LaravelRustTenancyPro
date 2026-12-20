//! BACKUP-001 live round trip: `backup_tenant` then `restore_tenant` with the real `mysqldump`
//! and `mysql` against a disposable database.
//!
//! Ignored by default. To run it, create an empty throw-away database and a login that owns it, put
//! `mysqldump` and `mysql` on `PATH`, and run
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host/database cargo test --features mysql --test backup_live -- --ignored`.
//! The URL has no port (the tools are called with `--host` only). Never point it at real data:
//! the test drops and recreates one table in that database.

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
    assert!(
        !host.contains(':'),
        "the backup tools take a host without a port"
    );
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
         INSERT INTO `af_round_trip` VALUES (1,'round-trip-marker'),(2,NULL);\n\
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
    assert!(rows.contains("round-trip-marker"), "{rows}");
    let _ = std::fs::remove_dir_all(&dir);
}
