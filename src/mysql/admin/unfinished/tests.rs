//! The rollback's drop against the state of the row. SQLite stands in for the central server and a
//! recorder for the `DROP DATABASE`.

use std::sync::atomic::{AtomicBool, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::Connection;

use super::*;
use crate::mysql::settings::test_settings;

async fn flag(conn: &Connection) -> Option<i64> {
    conn.query("SELECT provisioning FROM tenants WHERE `database` = 'tenant_acme'")
        .scalar::<i64>()
        .await
        .unwrap()
}

/// Rolls back `tenant_acme`, whose row has the flag `stored` (`None`: no row), with a drop that
/// answers `outcome`. Returns the answer, whether the drop ran, and the flag afterwards.
async fn rolled_back(
    name: &str,
    stored: Option<i64>,
    outcome: BackendResult<()>,
) -> (BackendResult<()>, bool, Option<i64>) {
    let file = format!("tp_unfinished_{name}_{}.sqlite", std::process::id());
    let path = std::env::temp_dir().join(file);
    let _ = std::fs::remove_file(&path);
    let database = path.clone();
    let app = Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_config(move |config, _| {
            let options = SqliteOptions::new()
                .filename(&database)
                .create_if_missing(true);
            let connections = &mut config.database.connections;
            connections.insert("mysql".into(), ConnectionConfig::sqlite(options));
            config.database.default = "mysql".into();
        })
        .create();
    let result = app
        .scope(async move || {
            let conn = laravel::db::connection("mysql").unwrap();
            conn.query(
                "CREATE TABLE tenants (id TEXT, `database` TEXT, provisioning INTEGER, \
                 updated_at TEXT)",
            )
            .statement()
            .await
            .unwrap();
            if let Some(flag) = stored {
                conn.query("INSERT INTO tenants VALUES ('acme', 'tenant_acme', ?, NULL)")
                    .bind(flag)
                    .insert()
                    .await
                    .unwrap();
            }
            let ran = AtomicBool::new(false);
            let name = DatabaseName::new("tenant_acme").unwrap();
            let answer = drop_while_unfinished(&test_settings(), &name, async || {
                ran.store(true, Ordering::SeqCst);
                outcome
            })
            .await;
            let after = flag(&conn).await;
            conn.close().await;
            (answer, ran.load(Ordering::SeqCst), after)
        })
        .await;
    let _ = std::fs::remove_file(&path);
    result
}

/// The run that rolls back is late: another one has finished the tenant.
#[laravel::test]
async fn the_database_of_a_finished_tenant_is_never_dropped() {
    let (answer, ran, after) = rolled_back("finished", Some(0), Ok(())).await;
    assert!(answer.unwrap_err().to_string().contains("finished or gone"));
    assert!(!ran, "nothing reached the server");
    assert_eq!(after, Some(0));

    let (answer, ran, _) = rolled_back("gone", None, Ok(())).await;
    assert!(answer.is_err() && !ran);
}

#[laravel::test]
async fn an_unfinished_row_forgets_its_database_only_after_the_drop() {
    let (answer, ran, after) = rolled_back("open", Some(2), Ok(())).await;
    assert_eq!((answer, ran, after), (Ok(()), true, Some(1)));

    let failed = Err(BackendError::new("the server is away"));
    let (answer, ran, after) = rolled_back("kept", Some(2), failed).await;
    assert!(
        answer
            .unwrap_err()
            .to_string()
            .contains("the server is away")
    );
    assert!(ran);
    assert_eq!(after, Some(2), "the row still owns the database");
}
