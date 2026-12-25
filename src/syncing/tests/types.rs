//! Every column type goes from a central table to a copy and reads back as the same value, with
//! and without NULL. SQLite runs here; the server engines are `#[ignore]`d live tests:
//! `TENANCY_PRO_TEST_MYSQL_URL` (MySQL or MariaDB) and `TENANCY_PG_URL` (PostgreSQL), each naming
//! a disposable database. They make and drop `tp_sync_*` and `tenancy_sync_*` tables in it.

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, AssertSqlSafe};

use super::super::apply::apply;
use super::super::resource::{ColumnType, SyncResource};
use super::{ADD, DELETE, DRY, SyncCounts};

fn resource() -> SyncResource {
    use ColumnType::*;
    SyncResource::new("types", "tp_sync_source", "k", Integer)
        .tenant_table("tp_sync_copy")
        .column("c_text", Text)
        .column("c_int", Integer)
        .column("c_float", Float)
        .column("c_bool", Boolean)
        .column("c_dec", Decimal)
        .column("c_bytes", Bytes)
        .column("c_date", Date)
        .column("c_datetime", DateTime)
        .column("c_stamp", Timestamp)
        .column("c_uuid", Uuid)
}

/// Uses one database as both sides: the tables differ.
async fn round_trip(config: ConnectionConfig, types: &str, bytes: &str) {
    let manager = db::manager();
    manager.add_connection("sync-types", config);
    let conn = db::connection("sync-types").unwrap();
    let run = |sql: String| {
        let conn = conn.clone();
        async move {
            conn.query(AssertSqlSafe(sql)).statement().await.unwrap();
        }
    };
    let drop = [
        "tp_sync_source",
        "tp_sync_copy",
        "tenancy_sync_rows",
        "tenancy_sync_locks",
    ];
    for table in drop {
        run(format!("DROP TABLE IF EXISTS {table}")).await;
    }
    for table in ["tp_sync_source", "tp_sync_copy"] {
        run(format!(
            "CREATE TABLE {table} (k BIGINT PRIMARY KEY, {types})"
        ))
        .await;
    }
    run(format!(
        "INSERT INTO tp_sync_source VALUES (1, 'x', -5, 1.5, TRUE, 12.30, {bytes}, \
         '2026-01-02', '2026-01-02 03:04:05', '2026-01-02 03:04:05', \
         '67e55044-10b1-426f-9247-bb680e5fe0c8')"
    ))
    .await;
    run("INSERT INTO tp_sync_source (k) VALUES (2)".to_owned()).await;

    let resource = resource();
    let mut got = Vec::new();
    for options in [DRY, ADD, ADD] {
        got.push(apply(&resource, &conn, &conn, "a", options).await.unwrap());
    }
    let inserted = SyncCounts {
        inserted: 2,
        ..SyncCounts::default()
    };
    let unchanged = SyncCounts {
        unchanged: 2,
        ..SyncCounts::default()
    };
    assert_eq!(got, [inserted, inserted, unchanged]);

    run("UPDATE tp_sync_source SET c_text = 'y' WHERE k = 2".to_owned()).await;
    let updated = apply(&resource, &conn, &conn, "a", ADD).await.unwrap();
    assert_eq!((updated.updated, updated.unchanged), (1, 1));
    run("DELETE FROM tp_sync_source".to_owned()).await;
    let deleted = apply(&resource, &conn, &conn, "a", DELETE).await.unwrap();
    assert_eq!(deleted.deleted, 2);

    for table in drop {
        run(format!("DROP TABLE IF EXISTS {table}")).await;
    }
    manager.remove_connection("sync-types");
}

fn app() -> laravel::Application {
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .create()
}

#[laravel::test]
async fn every_column_type_round_trips_on_sqlite() {
    let path = std::env::temp_dir().join(format!("tp_sync_types_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    app()
        .scope(async || {
            let options = laravel::config::database::SqliteOptions::new()
                .filename(&path)
                .create_if_missing(true);
            round_trip(
                ConnectionConfig::sqlite(options),
                "c_text TEXT, c_int INTEGER, c_float REAL, c_bool BOOLEAN, c_dec DECIMAL(10,2), \
                 c_bytes BLOB, c_date DATE, c_datetime DATETIME, c_stamp TIMESTAMP, c_uuid TEXT",
                "X'00ff'",
            )
            .await;
        })
        .await;
    let _ = std::fs::remove_file(&path);
}

#[cfg(feature = "mysql")]
#[laravel::test]
#[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn every_column_type_round_trips_on_mysql() {
    let url = std::env::var("TENANCY_PRO_TEST_MYSQL_URL").expect("set the variable");
    app()
        .scope(async || {
            round_trip(
                ConnectionConfig::new(url),
                "c_text VARCHAR(50), c_int BIGINT, c_float DOUBLE, c_bool BOOLEAN, \
                 c_dec DECIMAL(10,2), c_bytes VARBINARY(16), c_date DATE, c_datetime DATETIME, \
                 c_stamp TIMESTAMP NULL, c_uuid CHAR(36)",
                "X'00ff'",
            )
            .await;
        })
        .await;
}

#[cfg(feature = "postgres")]
#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn every_column_type_round_trips_on_postgres() {
    let url = std::env::var("TENANCY_PG_URL").expect("set the variable");
    app()
        .scope(async || {
            round_trip(
                ConnectionConfig::new(url),
                "c_text VARCHAR(50), c_int BIGINT, c_float DOUBLE PRECISION, c_bool BOOLEAN, \
                 c_dec NUMERIC(10,2), c_bytes BYTEA, c_date DATE, c_datetime TIMESTAMP, \
                 c_stamp TIMESTAMPTZ, c_uuid UUID",
                "'\\x00ff'",
            )
            .await;
        })
        .await;
}
