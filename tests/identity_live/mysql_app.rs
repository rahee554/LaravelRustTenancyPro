//! The application of the live MySQL and MariaDB identity tests. `central` and the tenant names
//! differ per test program, so two programs can use one server.

use std::sync::Arc;
use std::time::Duration;

use laravel::config::database::ConnectionConfig;
use laravel::container::Registrar;
use laravel::db::{AssertSqlSafe, Migrations};
use laravel::testing::{MakesConsoleRequests, MakesHttpRequests};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::middleware::{InitializeTenancy, TenantConnection};
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
use laravel_rust_tenancy_pro::pool::{PoolBudget, PoolLimits};
use laravel_rust_tenancy_pro::resolver::DomainResolver;
use laravel_rust_tenancy_pro::seeding::{ModuleSeeders, SeedFuture, SeedTarget, SeederFn};
use laravel_rust_tenancy_pro::{
    CORE, ConnectionSettings, ModuleCatalog, ModuleMigrations, Secret, TenancyServiceProvider,
};

laravel::db::migrations!(fn core_migrations = "tests/fixtures/tenant_migrations");

pub const URL: &str = "TENANCY_PRO_TEST_MYSQL_URL";

/// The body names the database the handler is on.
async fn database() -> laravel::Result<String> {
    let name = laravel::db::default_connection()?
        .query("SELECT DATABASE()")
        .scalar::<String>()
        .await?;
    Ok(name.unwrap_or_default())
}

/// The cipher of the handler's connection; empty without TLS. MySQL only.
async fn cipher() -> laravel::Result<String> {
    let cipher = laravel::db::default_connection()?
        .query(
            "SELECT VARIABLE_VALUE FROM performance_schema.session_status \
             WHERE VARIABLE_NAME = 'Ssl_cipher'",
        )
        .scalar::<String>()
        .await?;
    Ok(cipher.unwrap_or_default())
}

fn seeder() -> SeederFn {
    Arc::new(|_: SeedTarget| -> SeedFuture { Box::pin(async { Ok(()) }) })
}

/// `GET /database` and `GET /cipher` on a tenant's host. Each keeps the tenant's record after its
/// first request, as a server does.
pub fn app(url: &str, central_name: &'static str, identity: &'static str) -> laravel::Application {
    app_with(url, central_name, identity, None)
}

/// [`app`], with the tenants' folders (their backups too) in `folders`.
pub fn app_with(
    url: &str,
    central_name: &'static str,
    identity: &'static str,
    folders: Option<std::path::PathBuf>,
) -> laravel::Application {
    let shape = "mysql://user:password@host:port/database";
    let (_, rest) = url.split_once("://").expect(shape);
    let (login, address) = rest.rsplit_once('@').expect(shape);
    let (username, password) = login.split_once(':').expect(shape);
    let (host, _) = address.split_once('/').expect(shape);
    let server = ServerDefaults {
        host: host.to_owned(),
        username: username.to_owned(),
        password: Secret::new(password),
    };
    let timeouts = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    };
    let settings = MysqlSettings::new("central", central_name, server, timeouts)
        .expect("valid settings")
        .with_admin_connection("setup");
    let stack = MysqlTenancy::new(
        settings,
        ModuleCatalog::new([]).expect("core only"),
        ModuleMigrations::new().register(CORE, core_migrations),
        ModuleSeeders::new().register(CORE, seeder()),
    );
    let (backend, loader) = (stack.backend(), stack.loader());
    let pools = PoolBudget::new(PoolLimits::new(2, 20, 10).expect("limits"));
    let mut connection = TenantConnection::new(pools, timeouts);
    // MariaDB has its own SQL in places.
    if url.starts_with("mariadb:") {
        connection = connection.with_mariadb();
    }
    let engine = connection.engine().clone();
    let (base, _) = url.rsplit_once('/').expect(shape);
    let (setup, central) = (url.to_owned(), format!("{base}/{central_name}"));
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("TENANCY_PRO_DATABASE_IDENTITY", identity)
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("setup".into(), ConnectionConfig::new(setup.clone()));
            connections.insert("central".into(), ConnectionConfig::new(central.clone()));
            config.database.default = "central".into();
        })
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .with_services(move |app: &mut Registrar| {
            app.instance(engine);
            if let Some(folders) = folders {
                app.instance(laravel_rust_tenancy_pro::tenant_folder::TenantFolders::new(
                    folders,
                ));
            }
            stack.register(app);
        })
        .with_routing(move |routing, _| {
            let resolver = || {
                InitializeTenancy::new(
                    Box::new(DomainResolver),
                    backend.clone(),
                    loader.clone(),
                    "x-tenant",
                )
            };
            let (first, second) = (resolver(), resolver());
            routing.routes(move |route| {
                route
                    .get("/database", database)
                    .middleware(first)
                    .middleware(connection.clone());
                route
                    .get("/cipher", cipher)
                    .middleware(second)
                    .middleware(connection);
            });
        })
        .create()
}

/// The status and body of a page of the tenant `acme`.
pub async fn page(app: &laravel::Application, path: &str) -> (u16, String) {
    let response = app.get(format!("http://acme.example.com{path}")).await;
    (response.status().as_u16(), response.text())
}

pub async fn sql(app: &laravel::Application, statement: String) {
    app.scope(async move || {
        laravel::db::connection("setup")
            .expect("setup")
            .query(AssertSqlSafe(statement))
            .statement()
            .await
            .expect("a setup statement");
    })
    .await;
}

pub async fn value(app: &laravel::Application, query: String) -> Option<String> {
    app.scope(async move || {
        laravel::db::connection("setup")
            .expect("setup")
            .query(AssertSqlSafe(query))
            .scalar::<String>()
            .await
            .ok()
            .flatten()
    })
    .await
}

/// An empty central database with the package's tables.
pub async fn prepare(app: &laravel::Application, central: &str) {
    sql(app, format!("DROP DATABASE IF EXISTS {central}")).await;
    sql(app, format!("CREATE DATABASE {central}")).await;
    app.scope(async || {
        let mut set = Migrations::default();
        set.add(central_migrations());
        Migrator {
            connection: laravel::db::connection("central").unwrap(),
            migrations: &set,
        }
        .migrate(|_| {})
        .await
        .expect("central migrations");
    })
    .await;
}

pub async fn passes(app: &laravel::Application, command: &str) {
    app.command(command).await.assert_successful();
}

pub async fn fails(app: &laravel::Application, command: &str) {
    app.command(command).await.assert_failed();
}
