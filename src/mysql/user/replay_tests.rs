//! `CREATE USER` must not be replayed after a lost connection, which the framework does for every
//! query outside a transaction. SQLite stands in for the server: it shows the statement is sent
//! inside a transaction and that the password is still read from its result.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;

use super::AccountAdmin;

#[laravel::test]
async fn create_user_runs_in_a_transaction() {
    let path = std::env::temp_dir().join(format!("tp_create_user_{}.sqlite", std::process::id()));
    let app = laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .create();
    app.scope(async || {
        let options = SqliteOptions::new().filename(&path).create_if_missing(true);
        let conn = db::manager()
            .connect(ConnectionConfig::sqlite(options))
            .unwrap();
        let begun = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&begun);
        conn.before_starting_transaction(move |_, _| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });

        let sql = "SELECT 'generated-by-the-server' AS \"generated password\"".to_owned();
        let password = AccountAdmin::create_user(&conn, sql).await.unwrap();

        assert_eq!(password.unwrap().expose(), "generated-by-the-server");
        assert_eq!(begun.load(Ordering::SeqCst), 1);
        conn.close().await;
    })
    .await;
    let _ = std::fs::remove_file(&path);
}
