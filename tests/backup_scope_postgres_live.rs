//! Live backups of a database and files together, with the real `pg_dump` and `pg_restore`.
//!
//! Ignored by default. Set `TENANCY_PG_URL` to a superuser on a scratch server; the tools come from
//! the search path or `TENANCY_PRO_PG_DUMP` and `TENANCY_PRO_PG_RESTORE`. Makes and drops the database
//! `tp_scope_live` and the role `tp_scope_login`, and nothing else.
#![cfg(feature = "postgres")]

mod backup_common;
#[path = "backup_scope/scenario.rs"]
mod scenario;
#[allow(dead_code)]
#[path = "postgres_canary/support.rs"]
mod support;

use std::collections::BTreeMap;
use std::time::Duration;

use backup_common::{Backend, Connections, dir};
use laravel_rust_tenancy_pro::ops::backup::{
    BackupLocation, BackupSettings, StopFlag, SystemRunner,
};
use laravel_rust_tenancy_pro::ops::tenant_backup::{BackupEngine, TenantBackups};
use laravel_rust_tenancy_pro::postgres::{PgBackup, PostgresConnectionSettings};
use laravel_rust_tenancy_pro::{ConnectionSettings, DatabaseName, Secret, TenantDatabase};
use support::{ADMIN, Server, connection, live_app, register, run, skip, text, url};

const NAME: &str = "tp_scope_live";
const LOGIN: &str = "tp_scope_login";
/// Letters and digits only. For a role that lives as long as the test.
const LOGIN_PW: &str = "tpScopeThrowAway1";
const CONNECTION: &str = "tp_scope_tenant";

struct Tenant;

impl scenario::Data for Tenant {
    async fn write(&self, value: &str) {
        let conn = connection(CONNECTION).unwrap();
        run(&conn, "DELETE FROM notes").await.unwrap();
        let sql = format!("INSERT INTO notes VALUES ('{value}')");
        run(&conn, &sql).await.unwrap();
    }
    async fn read(&self) -> String {
        let conn = connection(CONNECTION).unwrap();
        text(&conn, "SELECT v FROM notes").await.unwrap()
    }
    async fn unmigrate(&self) {
        let conn = connection(CONNECTION).unwrap();
        run(&conn, "DROP TABLE IF EXISTS later CASCADE")
            .await
            .unwrap();
    }
    async fn migrate(&self) {
        let conn = connection(CONNECTION).unwrap();
        for sql in [
            "DROP TABLE IF EXISTS later CASCADE",
            "CREATE TABLE later (id int)",
            "CREATE VIEW later_view AS SELECT id FROM later",
        ] {
            run(&conn, sql).await.unwrap();
        }
    }
    async fn migrated(&self) -> bool {
        let conn = connection(CONNECTION).unwrap();
        let sql = "SELECT count(*)::text FROM pg_class WHERE relname LIKE 'later%' \
                   AND relnamespace = 'public'::regnamespace";
        text(&conn, sql).await.unwrap() != "0"
    }
}

fn engine(server: &Server) -> BackupEngine {
    let wait = Duration::from_secs(10);
    let settings = PostgresConnectionSettings::new(ConnectionSettings {
        acquire_timeout: wait.into(),
        idle_timeout: wait.into(),
    });
    let mut pg = PgBackup::new(settings.with_ssl_mode(server.ssl_mode));
    if let Ok(program) = std::env::var("TENANCY_PRO_PG_DUMP") {
        pg.dump_program = program;
    }
    if let Ok(program) = std::env::var("TENANCY_PRO_PG_RESTORE") {
        pg.restore_program = program;
    }
    BackupEngine::Postgres(pg)
}

async fn reset() {
    let admin = connection(ADMIN).unwrap();
    for sql in [
        format!("DROP DATABASE IF EXISTS {NAME} WITH (FORCE)"),
        format!("DROP ROLE IF EXISTS {LOGIN}"),
    ] {
        run(&admin, &sql).await.unwrap();
    }
}

#[laravel::test(app = live_app)]
#[ignore = "needs live PostgreSQL and its client tools: set TENANCY_PG_URL"]
async fn a_database_and_its_files_go_back_together() {
    let Some(url) = url() else {
        return skip("backup_scope_postgres_live");
    };
    let server = Server::parse(&url).unwrap();
    reset().await;
    let admin = connection(ADMIN).unwrap();
    for sql in [
        format!("CREATE ROLE {LOGIN} LOGIN PASSWORD '{LOGIN_PW}'"),
        format!("CREATE DATABASE {NAME} OWNER {LOGIN}"),
    ] {
        run(&admin, &sql).await.unwrap();
    }
    let conn = register(CONNECTION, server.url_as(LOGIN, LOGIN_PW, NAME)).unwrap();
    run(&conn, "CREATE TABLE notes (v text)").await.unwrap();
    let db = TenantDatabase::new(
        server.endpoint.clone(),
        DatabaseName::new(NAME).unwrap(),
        LOGIN.to_owned(),
        Secret::new(LOGIN_PW),
    );
    let (base, backups) = (dir("scope-pg"), dir("scope-pg-out"));
    scenario::run(
        TenantBackups {
            backend: &Backend(vec!["a"]),
            connections: &Connections(BTreeMap::from([("a", db)])),
            runner: &SystemRunner,
            engine: &engine(&server),
            location: &BackupLocation::Directory(backups.clone()),
            settings: &BackupSettings::new("unused"),
            stop: StopFlag::default(),
        },
        &backups,
        &base,
        NAME,
        &Tenant,
        None,
    )
    .await;
    reset().await;
    for dir in [base, backups] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
