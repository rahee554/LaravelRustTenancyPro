//! `CREATE ROLE` must not be replayed after a lost connection, which the framework does for every
//! query outside a transaction. SQLite stands in for the server: it shows the statement is sent
//! inside a transaction.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db;

use super::RoleAdmin;
use crate::secret::Secret;

#[laravel::test]
async fn create_role_runs_in_a_transaction() {
    let path = std::env::temp_dir().join(format!("tp_create_role_{}.sqlite", std::process::id()));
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

        let statement = Secret::new("CREATE TABLE tr_acme (id INTEGER)");
        RoleAdmin::create_role(&conn, statement).await.unwrap();

        assert_eq!(begun.load(Ordering::SeqCst), 1);
        conn.close().await;
    })
    .await;
    let _ = std::fs::remove_file(&path);
}
