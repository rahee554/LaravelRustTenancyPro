//! The SQL of [`SqlPendingStore`], on SQLite standing in for the central database.

use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::db::AssertSqlSafe;

use super::*;

fn app() -> laravel::Application {
    let path = std::env::temp_dir().join(format!("tp_pending_{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_config(move |config, _| {
            let options = SqliteOptions::new().filename(&path).create_if_missing(true);
            config
                .database
                .connections
                .insert("central".into(), ConnectionConfig::sqlite(options));
            config.database.default = "central".into();
        })
        .create()
}

#[laravel::test]
async fn one_claim_wins_and_every_change_needs_the_state_it_names() {
    app()
        .scope(async || {
            let conn = laravel::db::connection("central").unwrap();
            for sql in [
                "CREATE TABLE tenant_pending_databases (name TEXT PRIMARY KEY, state TEXT, \
                 migrations TEXT, claimed_by TEXT UNIQUE)",
                "CREATE TABLE tenants (id TEXT PRIMARY KEY, `database` TEXT, \
                 provisioning INTEGER)",
                "INSERT INTO tenants VALUES ('t', 'used', 0), ('u', 'half', 2)",
            ] {
                conn.query(AssertSqlSafe(sql)).statement().await.unwrap();
            }
            let store = SqlPendingStore::new("central");
            let name = |n: &str| DatabaseName::new(n).unwrap();
            let (p, q) = (name("p"), name("q"));
            let (a, b) = (TenantId::new("a").unwrap(), TenantId::new("b").unwrap());
            let schema = vec!["m1".to_owned(), "m2".to_owned()];
            for database in [&p, &q] {
                store.insert(database).await.unwrap();
                assert!(!store.claim(database, &a).await.unwrap(), "still building");
                assert!(
                    store
                        .publish(database, PendingState::Building, &schema)
                        .await
                        .unwrap()
                );
            }
            assert!(store.insert(&p).await.is_err(), "one record per name");
            assert!(store.claim(&p, &a).await.unwrap());
            assert!(!store.claim(&p, &b).await.unwrap(), "already claimed");
            assert!(!store.claim(&q, &a).await.unwrap(), "one claim per id");
            assert!(!store.release(&p, &b).await.unwrap(), "not b's claim");

            let rows = store.list().await.unwrap();
            assert_eq!(rows[0].claimed_by.as_ref(), Some(&a));
            assert_eq!(rows[0].state, PendingState::Claimed);
            assert_eq!(rows[1].migrations, schema);

            assert!(store.release(&p, &a).await.unwrap());
            assert!(
                !store
                    .set_state(&p, PendingState::Claimed, PendingState::Removing)
                    .await
                    .unwrap()
            );
            assert!(
                store
                    .set_state(&p, PendingState::Ready, PendingState::Removing)
                    .await
                    .unwrap()
            );
            assert!(!store.claim(&p, &b).await.unwrap(), "being removed");
            store.delete(&p).await.unwrap();
            store.delete(&p).await.unwrap();
            assert_eq!(store.list().await.unwrap().len(), 1);

            for (database, want) in [("used", Some(false)), ("half", Some(true)), ("q", None)] {
                let got = store.tenant_naming(&name(database)).await.unwrap();
                assert_eq!(got, want, "{database}");
            }
            conn.close().await;
        })
        .await;
}
