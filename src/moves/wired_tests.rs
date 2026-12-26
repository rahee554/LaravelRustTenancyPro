use std::sync::Arc;

use laravel::Application;
use laravel::container::Registrar;

use super::*;
use crate::TenancyServiceProvider;
use crate::fake_backend::FakeBackend;
use crate::maintenance::{
    DEFAULT_MAINTENANCE_TTL, MaintenanceState, MaintenanceStore, MemoryMaintenanceStore,
    SqlMaintenanceStore,
};
use crate::middleware::{InitializeTenancy, TenantConnection};
use crate::resolver::{ResolverKind, build};

fn sql_cache() -> MaintenanceCache {
    MaintenanceCache::with_default_ttl(Arc::new(SqlMaintenanceStore::new("central")))
}

/// What the application puts in front of its tenant routes.
enum Step {
    /// `InitializeTenancy`, as it is given to `with_http`.
    Own(Option<MaintenanceCache>),
    /// Middleware of the application's own.
    Unknown,
    /// The provider without `with_http`: the routes have middleware that cannot be seen.
    NoHttp,
    /// `TENANCY_PRO_ENABLED=false`.
    Off,
}

fn app(step: Step, declared: Option<MaintenanceCache>) -> Application {
    let enabled = if matches!(step, Step::Off) {
        "false"
    } else {
        "true"
    };
    let tenancy = TenantConnection::from_config(&Default::default()).expect("limits");
    let provider = TenancyServiceProvider::new();
    let provider = match step {
        Step::Own(cache) => {
            let backend = Arc::new(FakeBackend::default());
            let loader = Arc::new(NoTenants);
            let step =
                InitializeTenancy::new(build(ResolverKind::Domain, ""), backend, loader, "X");
            match cache {
                Some(cache) => provider.with_http(step.with_maintenance(cache), tenancy),
                None => provider.with_http(step, tenancy),
            }
        }
        Step::Unknown | Step::Off => {
            provider.with_http(laravel::http::MiddlewareGroup::new(), tenancy)
        }
        Step::NoHttp => provider,
    };
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("TENANCY_PRO_ENABLED", enabled)
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_services(move |app: &mut Registrar| {
            if let Some(cache) = &declared {
                app.instance(cache.clone());
            }
        })
        .create()
}

struct NoTenants;

impl crate::queue::TenantLoader for NoTenants {
    fn load<'a>(
        &'a self,
        _: &'a crate::tenant::TenantId,
    ) -> crate::backend::BoxFuture<'a, crate::backend::BackendResult<Option<crate::Tenant>>> {
        Box::pin(async { Ok(None) })
    }
}

async fn asked(app: Application) -> MoveResult<MaintenanceCache> {
    app.scope(async || maintenance("central").await).await
}

#[laravel::test]
async fn no_move_begins_when_the_request_path_does_not_stop_visitors() {
    let refused = |answer: MoveResult<MaintenanceCache>| match answer {
        Err(MoveError::Refused(text)) => text,
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("accepted"),
    };
    // The provider wires maintenance, also behind a resolver step of the application's own.
    assert!(asked(app(Step::Own(None), None)).await.is_ok());
    assert!(asked(app(Step::Unknown, None)).await.is_ok());
    assert!(asked(app(Step::Own(Some(sql_cache())), None)).await.is_ok());

    let text = refused(asked(app(Step::NoHttp, None)).await);
    for line in [
        "providers.add(TenancyServiceProvider::new().with_http(resolver, tenancy));",
        "app.instance(maintenance_cache.clone());",
    ] {
        assert!(text.contains(line), "{text}");
    }
    assert!(asked(app(Step::NoHttp, Some(sql_cache()))).await.is_ok());

    let text = refused(asked(app(Step::Off, Some(sql_cache()))).await);
    assert!(text.contains("TENANCY_PRO_ENABLED=true"), "{text}");
}

#[laravel::test]
async fn no_move_begins_when_a_server_could_not_learn_of_it() {
    let memory = || MaintenanceCache::with_default_ttl(Arc::new(MemoryMaintenanceStore::default()));
    for app in [
        app(Step::Own(Some(memory())), None),
        app(Step::NoHttp, Some(memory())),
    ] {
        let Err(MoveError::Refused(text)) = asked(app).await else {
            panic!("accepted");
        };
        assert!(
            text.contains("SqlMaintenanceStore::new(\"central\")"),
            "{text}"
        );
    }
}

#[laravel::test]
async fn the_wait_is_longer_than_a_server_trusts_what_it_read() {
    let cache = sql_cache();
    assert_eq!(cache.lifetime(), DEFAULT_MAINTENANCE_TTL);
    assert!(drain_is_enough(&cache, DEFAULT_MAINTENANCE_TTL).is_err());
    assert!(drain_is_enough(&cache, Duration::ZERO).is_err());
    assert!(drain_is_enough(&cache, super::super::MoveOptions::default().drain).is_ok());
}

#[laravel::test]
async fn an_entry_the_request_path_does_not_see_stops_the_move() {
    let store = Arc::new(MemoryMaintenanceStore::default());
    let cache = MaintenanceCache::with_default_ttl(store.clone());
    let scope = MaintenanceScope::Tenant(crate::TenantId::new("acme").expect("an id"));
    assert!(sees(&cache, &scope).await.is_err());
    let state = MaintenanceState::new(None, None, 1).expect("a state");
    store.put(&scope, &state).await.expect("written");
    assert!(sees(&cache, &scope).await.is_ok());
}

#[cfg(all(feature = "mysql", feature = "postgres", feature = "sqlite"))]
mod engines {
    use laravel::config::Env;

    use super::*;
    use crate::middleware::{ConnectionSettings, TenantEngine, TenantEngines};
    use crate::module_store::TenancyModules;
    use crate::modules::ModuleCatalog;
    use crate::mysql::{MysqlTenancy, settings::test_settings};
    use crate::postgres::{PostgresAdminSettings, PostgresConnectionSettings, PostgresTenancy};
    use crate::seeding::ModuleSeeders;
    use crate::sqlite::SqliteDirectory;
    use crate::test_migrations::core_migrations;
    use crate::{ModuleMigrations, pool::ConnectionEngine::*};

    fn core() -> ModuleMigrations {
        ModuleMigrations::new().register("core", core_migrations)
    }

    #[derive(Clone, Copy, Debug)]
    enum Stack {
        Mysql,
        Postgres,
        Both,
        Files,
        FilesBesideMysql,
        None,
    }

    fn register(stack: Stack, app: &mut Registrar) {
        let catalog = || ModuleCatalog::new([]).expect("core only");
        let mysql = MysqlTenancy::new(test_settings(), catalog(), core(), ModuleSeeders::new());
        let tenants =
            PostgresConnectionSettings::new(ConnectionSettings::from_config(&Default::default()));
        let postgres = PostgresTenancy::new(
            PostgresAdminSettings::new("central", "central_db", "admin", tenants),
            catalog(),
            core(),
        );
        let files = TenancyModules::new(catalog(), core(), ModuleSeeders::new()).with_backend();
        match stack {
            Stack::Mysql => mysql.register(app),
            Stack::Postgres => postgres.register(app).expect("registered"),
            Stack::Both => {
                mysql.register(app);
                let both = postgres.in_front_of(&mysql);
                both.register(app).expect("registered");
            }
            Stack::Files => files.register(app),
            Stack::FilesBesideMysql => {
                files.register(app);
                mysql.register(app);
            }
            Stack::None => {}
        }
    }

    async fn served(stack: Stack, central: &'static str) -> Vec<ConnectionEngine> {
        let folder = std::env::temp_dir().join(format!("tp-wired-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let directory = SqliteDirectory::new(&folder).expect("a directory");
        let engines = TenantEngines::new(TenantEngine::sqlite(directory));
        let app = Application::configure()
            .replace_env(Env::default())
            .with_config(move |config, _| config.database.default = central.into())
            .with_services(move |app: &mut Registrar| {
                register(stack, app);
                app.instance(engines.clone());
            })
            .create();
        let mut out = Vec::new();
        for engine in [MySql, MariaDb, Postgres, Sqlite] {
            if app.scope(async || serves(engine).await).await.is_ok() {
                out.push(engine);
            }
        }
        out
    }

    #[laravel::test]
    async fn a_tenant_only_goes_where_it_can_be_migrated_and_dropped() {
        let cases = [
            // The audit's case: only the MySQL stack, and a SQLite directory in the engines.
            (Stack::Mysql, "central", vec![MySql, MariaDb]),
            (Stack::Postgres, "central", vec![Postgres, Sqlite]),
            (
                Stack::Both,
                "central",
                vec![MySql, MariaDb, Postgres, Sqlite],
            ),
            // The crate's SQLite admin works on the default connection only.
            (Stack::Both, "other", vec![MySql, MariaDb, Postgres]),
            (Stack::Files, "central", vec![Sqlite]),
            // Registered last, the MySQL stack is the one that is asked.
            (Stack::FilesBesideMysql, "central", vec![MySql, MariaDb]),
            (Stack::None, "central", vec![]),
        ];
        for (stack, central, expected) in cases {
            assert_eq!(
                served(stack, central).await,
                expected,
                "{stack:?} {central}"
            );
        }
    }
}
