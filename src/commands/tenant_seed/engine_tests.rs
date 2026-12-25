//! `tenant:seed` opens the tenant's database on the process's [`TenantEngine`] and nothing else:
//! no engine registered fails closed, and an existing registration of its private
//! `seed:tenant:<id>` is reused only when it is exactly that tenant's connection on that engine
//! (ADR-0009). The pool budget's `tenant:<id>` is never used, reused or removed (re-review L3).

use std::sync::{Arc, Mutex};

use laravel::config::database::{MySqlOptions, Source};
use laravel::testing::MakesConsoleRequests;

use super::tests::{Ledger, Loader, line};
use super::*;
use crate::fake_backend::FakeBackend;
use crate::middleware::test_support::{
    every_configuration, every_stored, kind_of, serial, tenant_on,
};
use crate::pool::ConnectionEngine;
use crate::pool::tests::tenant;
use crate::seeding::SeederFn;

/// The engine a seeder run's connection is registered on, or `Unregistered` when the framework
/// has no configuration for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    MySql,
    Sqlite,
    Unregistered,
}

/// Each seeder run records the engine of its connection.
type Runs = Arc<Mutex<Vec<Seen>>>;

fn recorder(runs: Runs) -> SeederFn {
    Arc::new(move |target: SeedTarget| {
        let runs = runs.clone();
        Box::pin(async move {
            let seen = match db::manager().configuration(target.connection()) {
                Ok(c) if matches!(c.source, Source::MySql(_)) => Seen::MySql,
                Ok(c) if is_sqlite(&c.source) => Seen::Sqlite,
                _ => Seen::Unregistered,
            };
            runs.lock().unwrap().push(seen);
            Ok(())
        })
    })
}

#[cfg(feature = "sqlite")]
fn is_sqlite(source: &Source) -> bool {
    matches!(source, Source::Sqlite(_))
}

#[cfg(not(feature = "sqlite"))]
fn is_sqlite(_source: &Source) -> bool {
    false
}

/// Tenant `id` owns `<id>.example.com`, is active and has `inventory` pending.
fn app(id: &str, engine: Option<TenantEngine>, runs: Runs) -> laravel::Application {
    let backend = Arc::new(
        FakeBackend::default()
            .tenant(id, &format!("{id}.example.com"), &[], &[])
            .seeders(Target::Tenant(id.to_owned()), &["inventory"]),
    );
    let loader = Arc::new(Loader::default());
    loader.0.lock().unwrap().insert(id.to_owned(), tenant(id));
    let ledger = Arc::new(Ledger::default());
    let seeders = ModuleSeeders::new().register("inventory", recorder(runs));
    laravel::Application::configure()
        .replace_env(laravel::config::Env::default())
        .with_services(move |app: &mut Registrar| {
            crate::commands::register(app);
            app.instance_as::<dyn TenancyBackend>(backend.clone());
            app.instance_as::<dyn TenantLoader>(loader.clone());
            app.instance_as::<dyn SeedLedger>(ledger.clone());
            app.instance(seeders.clone());
            if let Some(engine) = engine.clone() {
                app.instance(engine);
            }
        })
        .create()
}

/// Each seeder run records which engine its connection is registered on, by driver.
type Engines = Arc<Mutex<Vec<Option<ConnectionEngine>>>>;

fn engine_recorder(seen: Engines) -> SeederFn {
    Arc::new(move |target: SeedTarget| {
        let seen = seen.clone();
        Box::pin(async move {
            let config = db::manager().configuration(target.connection());
            let engine = config.ok().and_then(|config| kind_of(&config));
            seen.lock().unwrap().push(engine);
            Ok(())
        })
    })
}

/// Every configuration of engines, with every engine the tenant's record can name: the seeder runs
/// on that engine, or the command fails before any seeder.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn the_engine_stored_with_the_tenant_is_used_or_refused() {
    let _serial = serial();
    let id = "seed-stored";
    for engines in every_configuration() {
        for stored in every_stored() {
            let kinds = engines.kinds();
            let seen = Engines::default();
            let seeders = ModuleSeeders::new().register("inventory", engine_recorder(seen.clone()));
            let backend = Arc::new(
                FakeBackend::default()
                    .tenant(id, &format!("{id}.example.com"), &[], &[])
                    .seeders(Target::Tenant(id.to_owned()), &["inventory"]),
            );
            let loader = Arc::new(Loader::default());
            let record = tenant_on(id, stored);
            loader.0.lock().unwrap().insert(id.to_owned(), record);
            let engines = engines.clone();
            let app = laravel::Application::configure()
                .replace_env(laravel::config::Env::default())
                .with_services(move |app: &mut Registrar| {
                    crate::commands::register(app);
                    app.instance_as::<dyn TenancyBackend>(backend.clone());
                    app.instance_as::<dyn TenantLoader>(loader.clone());
                    app.instance_as::<dyn SeedLedger>(Arc::new(Ledger::default()));
                    app.instance(seeders.clone());
                    app.instance(engines.clone());
                })
                .create();
            let result = app.command(&line(id, "inventory")).await;
            let wanted = stored.unwrap_or(kinds[0]);
            if kinds.contains(&wanted) {
                result.assert_successful();
                assert_eq!(*seen.lock().unwrap(), [Some(wanted)]);
            } else {
                result
                    .assert_failed()
                    .assert_error_output_contains(&format!("`{wanted}`"))
                    .assert_error_output_missing(id);
                assert!(seen.lock().unwrap().is_empty(), "no seeder ran");
            }
        }
    }
}

#[laravel::test]
async fn no_registered_engine_fails_closed_before_any_seeder() {
    let runs = Runs::default();
    let app = app("seed-noeng", None, runs.clone());
    app.command(&line("seed-noeng", "inventory"))
        .await
        .assert_failed();
    assert!(runs.lock().unwrap().is_empty());
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn an_existing_registration_for_another_database_is_refused() {
    let _serial = crate::middleware::test_support::serial();
    let runs = Runs::default();
    let app = app("seed-foreign", Some(TenantEngine::MySql), runs.clone());
    // `seed:tenant:seed-foreign` is already registered, but for another tenant's database.
    let foreign = ConnectionConfig::mysql(
        MySqlOptions::new()
            .host("127.0.0.1")
            .database("tenant_somebody_else"),
    );
    app.scope(async move || {
        db::manager().add_connection("seed:tenant:seed-foreign", foreign);
    })
    .await;
    let result = app.command(&line("seed-foreign", "inventory")).await;
    result
        .assert_failed()
        .assert_error_output_contains(FOREIGN_REGISTRATION)
        .assert_error_output_missing("seed-foreign")
        .assert_error_output_missing("somebody_else");
    assert!(runs.lock().unwrap().is_empty(), "no seeder ran");
    let kept = app
        .scope(async || {
            let manager = db::manager();
            let kept = manager
                .configuration("seed:tenant:seed-foreign")
                .map(|c| c.source);
            manager.remove_connection("seed:tenant:seed-foreign");
            kept
        })
        .await;
    assert!(
        matches!(kept, Ok(Source::MySql(ref o)) if o.database.as_deref() == Some("tenant_somebody_else")),
        "the refused command leaves the existing registration alone"
    );
}

#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn the_pool_budget_connection_is_never_used_or_removed() {
    let _serial = crate::middleware::test_support::serial();
    let runs = Runs::default();
    let app = app("seed-pool", Some(TenantEngine::MySql), runs.clone());
    // A request or job holds the budget's `tenant:seed-pool` (here for another database).
    let held = ConnectionConfig::mysql(MySqlOptions::new().host("127.0.0.1").database("held"));
    app.scope(async move || db::manager().add_connection("tenant:seed-pool", held))
        .await;
    app.command(&line("seed-pool", "inventory"))
        .await
        .assert_successful();
    assert_eq!(*runs.lock().unwrap(), [Seen::MySql], "ran once, on MySQL");
    let (held, private) = app
        .scope(async || {
            let manager = db::manager();
            let held = manager.configuration("tenant:seed-pool").map(|c| c.source);
            manager.remove_connection("tenant:seed-pool");
            let names = manager.connection_names();
            (held, names.contains(&"seed:tenant:seed-pool".to_owned()))
        })
        .await;
    assert!(
        matches!(held, Ok(Source::MySql(ref o)) if o.database.as_deref() == Some("held")),
        "the budget's registration is untouched"
    );
    assert!(!private, "the private connection was removed");
}

/// The guard removes exactly the registration `register` added, also when it is dropped by an
/// unwinding seeder, and `register` hands out no guard for one no run of this command holds.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn the_added_registration_is_removed_on_drop_and_a_reused_one_is_kept() {
    let _serial = crate::middleware::test_support::serial();
    let app = app("seed-guard", Some(TenantEngine::MySql), Runs::default());
    let (during, after, reused_guard, kept) = app
        .scope(async || {
            let engine = TenantEngine::MySql;
            let t = tenant("seed-guard");
            let name = seed_connection_name(&t.id);
            let config = connection_config(&engine, &t).unwrap();
            let added = register(&name, config.clone(), &engine, &t).unwrap();
            let has = |n: &str| db::manager().connection_names().iter().any(|x| x == n);
            let during = added.is_some() && has(&name);
            // A second run reuses it and shares it; dropping that share removes nothing.
            let reused = register(&name, config, &engine, &t).unwrap();
            let reused_guard = reused.is_some();
            drop(reused);
            let kept = has(&name);
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _held = added;
                panic!("seeder panics");
            }));
            assert!(panicked.is_err());
            (during, has(&name), reused_guard, kept)
        })
        .await;
    assert!(during, "the call that adds it holds the guard");
    assert!(
        reused_guard && kept,
        "a second run shares the registration, and its drop does not remove it"
    );
    assert!(!after, "the added registration is removed on unwind");
}

/// Two overlapping runs for one tenant share one registration: the first to finish leaves it for
/// the other, and the last to finish removes it.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn two_concurrent_guards_remove_the_registration_only_when_the_last_drops() {
    let _serial = crate::middleware::test_support::serial();
    let app = app("seed-two", Some(TenantEngine::MySql), Runs::default());
    let (after_first, after_second) = app
        .scope(async || {
            let engine = TenantEngine::MySql;
            let t = tenant("seed-two");
            let name = seed_connection_name(&t.id);
            let config = connection_config(&engine, &t).unwrap();
            let has = |n: &str| db::manager().connection_names().iter().any(|x| x == n);
            let first = register(&name, config.clone(), &engine, &t).unwrap();
            let second = register(&name, config, &engine, &t).unwrap();
            assert!(first.is_some() && second.is_some());
            drop(first);
            let after_first = has(&name);
            drop(second);
            (after_first, has(&name))
        })
        .await;
    assert!(
        after_first,
        "the first run to finish leaves it for the other"
    );
    assert!(!after_second, "the last run to finish removes it");
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use std::path::PathBuf;

    use laravel::config::database::SqliteOptions;

    use super::*;
    use crate::sqlite::SqliteDirectory;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("tp_seedeng_{label}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create scratch dir");
            Self(path)
        }

        fn engine(&self) -> TenantEngine {
            TenantEngine::sqlite(SqliteDirectory::flat(&self.0).expect("scratch dir"))
        }

        fn file(&self, id: &str) -> PathBuf {
            self.0
                .join(format!("tenant_{}.sqlite", id.replace('-', "_")))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[allow(clippy::await_holding_lock)]
    #[laravel::test]
    async fn sqlite_seeders_run_on_the_tenant_file_never_mysql() {
        let _serial = crate::middleware::test_support::serial();
        let scratch = Scratch::new("ok");
        std::fs::write(scratch.file("seed-sq"), b"").unwrap();
        let runs = Runs::default();
        let app = app("seed-sq", Some(scratch.engine()), runs.clone());
        app.command(&line("seed-sq", "inventory"))
            .await
            .assert_successful()
            .assert_output_contains("Seeded: inventory");
        assert_eq!(
            *runs.lock().unwrap(),
            [Seen::Sqlite],
            "the seeder ran on SQLite"
        );
    }

    #[laravel::test]
    async fn a_missing_sqlite_file_is_refused_and_not_created() {
        let scratch = Scratch::new("missing");
        let runs = Runs::default();
        let app = app("seed-sqgone", Some(scratch.engine()), runs.clone());
        app.command(&line("seed-sqgone", "inventory"))
            .await
            .assert_failed();
        assert!(runs.lock().unwrap().is_empty());
        assert!(!scratch.file("seed-sqgone").exists(), "file created");
    }

    #[allow(clippy::await_holding_lock)]
    #[laravel::test]
    async fn registrations_of_the_other_engine_are_refused_both_ways() {
        let _serial = crate::middleware::test_support::serial();
        let scratch = Scratch::new("cross");
        std::fs::write(scratch.file("seed-x"), b"").unwrap();
        let sqlite_config =
            ConnectionConfig::sqlite(SqliteOptions::new().filename(scratch.file("seed-x")));
        let mysql_config = TenantEngine::MySql
            .connection_config(
                &ConnectionSettings::from_config(&TenancyConfig::default()),
                &tenant("seed-x"),
                2,
            )
            .unwrap();

        // A SQLite process meets a MySQL registration, then a MySQL process a SQLite one.
        for (engine, existing) in [
            (scratch.engine(), mysql_config),
            (TenantEngine::MySql, sqlite_config),
        ] {
            let runs = Runs::default();
            let app = app("seed-x", Some(engine), runs.clone());
            app.scope(async move || {
                db::manager().add_connection("seed:tenant:seed-x", existing);
            })
            .await;
            let result = app.command(&line("seed-x", "inventory")).await;
            result
                .assert_failed()
                .assert_error_output_contains(FOREIGN_REGISTRATION)
                .assert_error_output_missing("tp_seedeng_");
            assert!(runs.lock().unwrap().is_empty(), "no seeder ran");
            app.scope(async || db::manager().remove_connection("seed:tenant:seed-x"))
                .await;
        }
    }

    #[allow(clippy::await_holding_lock)]
    #[laravel::test]
    async fn the_same_tenant_file_already_registered_is_reused_and_kept() {
        let _serial = crate::middleware::test_support::serial();
        let scratch = Scratch::new("reuse");
        std::fs::write(scratch.file("seed-re"), b"").unwrap();
        let engine = scratch.engine();
        let config = engine
            .connection_config(
                &ConnectionSettings::from_config(&TenancyConfig::default()),
                &tenant("seed-re"),
                2,
            )
            .unwrap();
        let runs = Runs::default();
        let app = app("seed-re", Some(engine), runs.clone());
        app.scope(async move || db::manager().add_connection("seed:tenant:seed-re", config))
            .await;
        app.command(&line("seed-re", "inventory"))
            .await
            .assert_successful();
        assert_eq!(*runs.lock().unwrap(), [Seen::Sqlite]);
        let kept = app
            .scope(async || {
                let manager = db::manager();
                let kept = manager
                    .connection_names()
                    .contains(&"seed:tenant:seed-re".to_owned());
                manager.remove_connection("seed:tenant:seed-re");
                kept
            })
            .await;
        assert!(
            kept,
            "a registration the command did not make is left in place"
        );
    }
}
