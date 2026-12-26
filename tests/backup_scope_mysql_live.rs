//! Live backups of a database and files together, with the real `mysqldump` and `mysql`.
//!
//! Ignored by default. Set `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` to a
//! throw-away server, with a login that may create databases, and put the tools on `PATH`. Makes and
//! drops the database `tp_scope_live` and nothing else.
#![cfg(feature = "laravel")]

mod backup_common;
#[path = "backup_scope/scenario.rs"]
mod scenario;

use std::collections::BTreeMap;
use std::fs::File;

use backup_common::*;
use laravel_rust_tenancy_pro::ops::backup::{
    BackupLocation, BackupSettings, ProcessRunner, StopFlag, SystemRunner, ToolIo,
};
use laravel_rust_tenancy_pro::ops::restore::restore_command;
use laravel_rust_tenancy_pro::ops::tenant_backup::{BackupEngine, TenantBackups};
use laravel_rust_tenancy_pro::{DatabaseName, Secret, TenantDatabase};

const NAME: &str = "tp_scope_live";

struct Client {
    db: TenantDatabase,
    settings: BackupSettings,
    dir: std::path::PathBuf,
}

impl Client {
    fn run(&self, sql: &str) -> String {
        let command = restore_command(&self.settings, &self.db).unwrap();
        let (input, output) = (self.dir.join("query.txt"), self.dir.join("answer.txt"));
        std::fs::write(&input, sql).unwrap();
        let io = ToolIo {
            stdin: Some(File::open(&input).unwrap()),
            stdout: Some(File::create(&output).unwrap()),
        };
        let out = block_on(SystemRunner.run(&command, io)).unwrap();
        assert!(out.success, "{out:?}");
        std::fs::read_to_string(&output).unwrap()
    }
}

impl scenario::Data for Client {
    async fn write(&self, value: &str) {
        self.run(&format!(
            "CREATE TABLE IF NOT EXISTS notes (v varchar(20)); DELETE FROM notes; \
             INSERT INTO notes VALUES ('{value}');"
        ));
    }
    async fn read(&self) -> String {
        let answer = self.run("SELECT v FROM notes;");
        answer.lines().last().unwrap_or_default().to_owned()
    }
    async fn unmigrate(&self) {
        self.run(
            "DROP VIEW IF EXISTS `later view`; DROP TABLE IF EXISTS `la-ter`; \
             DROP TABLE IF EXISTS `later parent`;",
        );
    }
    async fn migrate(&self) {
        // On Windows the client takes the console's character set, a view keeps it, and the restore
        // checks refuse a dump that names it. The names need quoting, and the reference stops a drop in the wrong order.
        self.run(
            "SET NAMES utf8mb4; \
             DROP VIEW IF EXISTS `later view`; DROP TABLE IF EXISTS `la-ter`; \
             DROP TABLE IF EXISTS `later parent`; \
             CREATE TABLE `later parent` (id int PRIMARY KEY); \
             CREATE TABLE `la-ter` (id int, FOREIGN KEY (id) REFERENCES `later parent` (id)); \
             CREATE VIEW `later view` AS SELECT id FROM `la-ter`;",
        );
    }
    async fn migrated(&self) -> bool {
        let answer = self.run(
            "SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() \
             AND TABLE_NAME LIKE 'la%';",
        );
        answer.lines().last() != Some("0")
    }
}

/// `mysql://user:password@host/database` with another database.
fn parse(url: &str) -> TenantDatabase {
    let rest = url.strip_prefix("mysql://").expect("a mysql:// URL");
    let (login, target) = rest.rsplit_once('@').expect("user:password@host/database");
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    let (host, name) = target.split_once('/').expect("host/database");
    TenantDatabase {
        host: host.to_owned(),
        name: DatabaseName::new(name).expect("a plain database name"),
        username: user.to_owned(),
        password: Secret::new(password),
        engine: None,
    }
}

#[test]
#[ignore = "needs live MySQL"]
fn a_database_and_its_files_go_back_together() {
    let url = std::env::var("TENANCY_PRO_TEST_MYSQL_URL")
        .expect("set TENANCY_PRO_TEST_MYSQL_URL to run this test");
    let (base, tools, backups) = (dir("scope-my"), dir("scope-my-sql"), dir("scope-my-out"));
    let settings = BackupSettings::new(&backups);
    let server = Client {
        db: parse(&url),
        settings: settings.clone(),
        dir: tools.clone(),
    };
    server.run(&format!(
        "DROP DATABASE IF EXISTS {NAME}; CREATE DATABASE {NAME};"
    ));
    let mut db = server.db.clone();
    db.name = DatabaseName::new(NAME).unwrap();
    let tenant = Client {
        db: db.clone(),
        settings: settings.clone(),
        dir: tools.clone(),
    };
    let run = || {
        block_on(scenario::run(
            TenantBackups {
                backend: &Backend(vec!["a"]),
                connections: &Connections(BTreeMap::from([("a", db.clone())])),
                runner: &SystemRunner,
                engine: &BackupEngine::MySql,
                location: &BackupLocation::Directory(backups.clone()),
                settings: &settings,
                stop: StopFlag::default(),
            },
            &backups,
            &base,
            NAME,
            &tenant,
            // The table is dropped and made again before this statement is reached.
            Some(|dump| {
                let bad = "INSERT INTO `no_such_table` VALUES (1);\n-- Dump completed";
                dump.replace("-- Dump completed", bad)
            }),
        ));
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    server.run(&format!("DROP DATABASE {NAME};"));
    for dir in [base, tools, backups] {
        let _ = std::fs::remove_dir_all(dir);
    }
    if let Err(why) = result {
        std::panic::resume_unwind(why);
    }
}
