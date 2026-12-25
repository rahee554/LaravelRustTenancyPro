//! The store's pure checks, and the store itself against a central database.

use serde_json::json;

use super::*;

#[test]
fn only_objects_or_null_are_accepted() {
    assert_eq!(members(None), Ok(None));
    assert_eq!(members(Some(json!({}))), Ok(Some(Members::new())));
    for bad in [json!([]), json!("x"), json!(1), json!(true), json!(null)] {
        assert!(members(Some(bad.clone())).is_err(), "{bad}");
    }
}

#[test]
fn only_strings_are_values() {
    assert_eq!(string_member(None), Ok(None));
    assert_eq!(string_member(Some(json!(null))), Ok(None));
    assert_eq!(string_member(Some(json!("Acme"))), Ok(Some("Acme".into())));
    for bad in [json!({}), json!([]), json!(1), json!(true)] {
        assert!(string_member(Some(bad.clone())).is_err(), "{bad}");
    }
}

#[cfg(any(feature = "sqlite", feature = "mysql", feature = "postgres"))]
mod databases {
    use laravel::Application;
    use laravel::config::database::ConnectionConfig;
    use laravel::crypt::{Cipher, Encrypter};
    use laravel::db;
    use laravel::testing::MakesConsoleRequests;

    use super::super::CentralSettingsStore;
    use crate::scope::scope_for_tests;
    use crate::secret::Secret;
    use crate::tenant_settings::{SettingsBackend, TenantSettings};

    const CENTRAL: &str = "central";

    fn app(central: ConnectionConfig) -> Application {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_config(move |config, _| {
                config
                    .database
                    .connections
                    .insert(CENTRAL.into(), central.clone());
                config.database.default = CENTRAL.into();
            })
            .with_services(crate::migrations::register)
            .create()
    }

    /// Every store operation, on a freshly migrated central database.
    async fn exercise(app: &Application) {
        app.command("migrate").await.assert_successful();
        app.scope(async || {
            let central = db::connection(CENTRAL).unwrap();
            for sql in [
                "INSERT INTO tenants (id) VALUES ('acme')",
                "INSERT INTO tenants (id) VALUES ('globex')",
            ] {
                central.query(sql).statement().await.unwrap();
            }
            let store = CentralSettingsStore::new(CENTRAL);
            let settings = TenantSettings::new(&store);
            let (acme, globex) = (scope_for_tests("acme"), scope_for_tests("globex"));

            assert_eq!(settings.get(&acme, "app.name").await, Ok(None));
            assert_eq!(settings.forget(&acme, "app.name").await, Ok(false));
            assert_eq!(settings.forget_all(&acme).await, Ok(0));

            // Dots, quotes and JSON path characters are plain name characters.
            let names = ["app.name", r#"say "hi" \ $[0].*"#, "caf\u{e9}"];
            for name in names {
                settings.set(&acme, name, "first").await.unwrap();
                settings.set(&acme, name, "it's \"x\"").await.unwrap();
                let read = settings.get(&acme, name).await.unwrap();
                assert_eq!(read.as_deref(), Some("it's \"x\""), "{name}");
                assert_eq!(settings.get(&globex, name).await, Ok(None), "{name}");
            }

            let key = Encrypter::new([1; 32], Cipher::Aes256Cbc).unwrap();
            let password = Secret::new("hunter2-mail-password");
            settings
                .set_secret(&acme, "mail.password", &password, &key)
                .await
                .unwrap();
            let read = settings.get_secret(&acme, "mail.password", &key).await;
            assert_eq!(read, Ok(Some(password)));
            let column = "SELECT CAST(settings AS CHAR(60000)) FROM tenants WHERE id = 'acme'";
            let column = if central.driver() == db::Driver::Postgres {
                "SELECT settings::text FROM tenants WHERE id = 'acme'"
            } else {
                column
            };
            let raw = central.query(column).scalar::<String>().await.unwrap();
            assert!(!raw.unwrap().contains("hunter2"), "plaintext at rest");

            assert_eq!(settings.forget(&acme, "app.name").await, Ok(true));
            assert_eq!(settings.forget_all(&acme).await, Ok(3));
            assert_eq!(settings.get(&acme, "caf\u{e9}").await, Ok(None));

            let ghost = scope_for_tests("ghost");
            assert!(store.get(&ghost, "n").await.is_err());
            assert!(store.put(&ghost, "n", "v").await.is_err());
            assert!(store.forget(&ghost, "n").await.is_err());
            assert!(store.forget_all(&ghost).await.is_err());

            let bad = "UPDATE tenants SET settings = '[1]' WHERE id = 'globex'";
            central.query(bad).statement().await.unwrap();
            assert!(settings.get(&globex, "n").await.is_err());
            assert!(settings.set(&globex, "n", "v").await.is_err());
        })
        .await;
    }

    #[cfg(feature = "sqlite")]
    #[laravel::test]
    async fn works_on_a_sqlite_central_database() {
        use laravel::config::database::SqliteOptions;

        let file = std::env::temp_dir().join(format!("tp_settings_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let options = SqliteOptions::new().filename(&file).create_if_missing(true);
        exercise(&app(ConnectionConfig::sqlite(options))).await;
        let _ = std::fs::remove_file(&file);
    }

    /// One statement outside a transaction, as `CREATE DATABASE` needs.
    #[cfg(any(feature = "mysql", feature = "postgres"))]
    async fn run(app: &Application, sql: String) {
        app.scope(async || {
            let central = db::connection(CENTRAL).unwrap();
            let query = central.query(db::AssertSqlSafe(sql)).unprepared();
            query.await.unwrap();
        })
        .await;
    }

    /// Makes the scratch database on the server the URL names, runs, and drops it.
    #[cfg(any(feature = "mysql", feature = "postgres"))]
    async fn on_server(variable: &str) {
        const SCRATCH: &str = "tp_settings_central";
        let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable}"));
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let (server, _) = path.rsplit_once('/').expect("a URL that names a database");
        let mut scratch = format!("{server}/{SCRATCH}");
        if !query.is_empty() {
            scratch = format!("{scratch}?{query}");
        }
        let setup = app(ConnectionConfig::new(url.clone()));
        run(&setup, format!("DROP DATABASE IF EXISTS {SCRATCH}")).await;
        run(&setup, format!("CREATE DATABASE {SCRATCH}")).await;
        let central = app(ConnectionConfig::new(scratch));
        exercise(&central).await;
        central
            .scope(async || db::connection(CENTRAL).unwrap().close().await)
            .await;
        run(&setup, format!("DROP DATABASE IF EXISTS {SCRATCH}")).await;
    }

    #[cfg(feature = "mysql")]
    #[laravel::test]
    #[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
    async fn works_on_a_mysql_or_mariadb_central_database() {
        on_server("TENANCY_PRO_TEST_MYSQL_URL").await;
    }

    #[cfg(feature = "postgres")]
    #[laravel::test]
    #[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
    async fn works_on_a_postgresql_central_database() {
        on_server("TENANCY_PG_URL").await;
    }
}
