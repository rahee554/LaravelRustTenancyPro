//! One application with tenants on all four engines, and the cleanup of its scratch objects.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use laravel::config::database::{ConnectionConfig, PostgresOptions, SslMode};
use laravel::container::Registrar;
use laravel::db::{self, AssertSqlSafe, Connection, Migrations};
use laravel_database::db::migrations::Migrator;
use laravel_rust_tenancy_pro::maintenance::{MaintenanceCache, SqlMaintenanceStore};
use laravel_rust_tenancy_pro::middleware::{
    ConnectionSettings, InitializeTenancy, TenantConnection, TenantEngine, TenantEngines,
};
use laravel_rust_tenancy_pro::migrations::central_migrations;
use laravel_rust_tenancy_pro::mysql::{
    DbHost, DbUserSettings, MysqlSettings, MysqlTenancy, ServerDefaults,
};
use laravel_rust_tenancy_pro::pool::{ConnectionEngine, PoolBudget, PoolLimits};
use laravel_rust_tenancy_pro::postgres::{
    PostgresAdminSettings, PostgresConnectionSettings, PostgresTenancy,
};
use laravel_rust_tenancy_pro::queue::TenantJobRuntime;
use laravel_rust_tenancy_pro::resolver::{ResolverKind, build};
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::{
    ModuleCatalog, ModuleMigrations, ModuleSeeders, Secret, TenancyServiceProvider,
};

pub const MYSQL: &str = "TENANCY_PRO_TEST_MYSQL_URL";
pub const MARIADB: &str = "TENANCY_PRO_TEST_MARIADB_URL";
pub const POSTGRES: &str = "TENANCY_PG_URL";
pub const PREFIX: &str = "tp_mv_";
const CENTRAL_DB: &str = "tp_mv_central";

/// Whether there is a MySQL server. Without one, MariaDB has the central tables and the new
/// tenants, and nothing is proven about MySQL.
pub fn with_mysql() -> bool {
    std::env::var_os(MYSQL).is_some()
}

/// The engine of the central tables and of new tenants.
pub fn main_engine() -> ConnectionEngine {
    if with_mysql() {
        ConnectionEngine::MySql
    } else {
        ConnectionEngine::MariaDb
    }
}

/// The variable with the server of [`main_engine`], and its admin connection.
fn main_server() -> (&'static str, &'static str) {
    if with_mysql() {
        (MYSQL, "mysql_admin")
    } else {
        (MARIADB, "mariadb_admin")
    }
}

/// Admin connections, and the engine each is of.
fn admins() -> Vec<(&'static str, &'static str)> {
    let mut all = vec![("mariadb_admin", "mariadb"), ("pg_admin", "pgsql")];
    if with_mysql() {
        all.insert(0, ("mysql_admin", "mysql"));
    }
    all
}

laravel::db::migrations!(fn move_migrations = "tests/fixtures/move_migrations");

/// `user`, `password`, `host:port` of a URL without percent-encoding.
fn parts(variable: &str) -> (String, String, String) {
    let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable} to run this"));
    let rest = url.split_once("://").expect("a URL").1;
    let (login, place) = rest.rsplit_once('@').expect("a login");
    let (user, password) = login.split_once(':').expect("a password");
    let endpoint = place.split('/').next().unwrap_or_default();
    for port in [":3306", ":5432"] {
        assert!(!endpoint.ends_with(port), "{variable} names a default port");
    }
    (user.to_owned(), password.to_owned(), endpoint.to_owned())
}

pub fn files() -> PathBuf {
    let base = std::env::var("TP_MV_FILES").map_or_else(
        |_| std::env::temp_dir().join(format!("tp_mv_{}", std::process::id())),
        PathBuf::from,
    );
    std::fs::create_dir_all(&base).expect("scratch folder");
    base
}

fn settings(variable: &str, admin: &str, connections: ConnectionSettings) -> MysqlSettings {
    let (username, password, host) = parts(variable);
    let server = ServerDefaults {
        host,
        username,
        password: Secret::new(password),
    };
    MysqlSettings::new("central", CENTRAL_DB, server, connections)
        .expect("settings")
        .with_admin_connection(admin)
        .with_db_users(DbUserSettings {
            // ADR-0005: MariaDB has no `RANDOM PASSWORD`, so its tenants share the server's login.
            enabled: variable == MYSQL,
            host: DbHost::new("%").expect("host"),
            max_user_connections: None,
        })
}

async fn add() -> laravel::Result<String> {
    let conn = db::default_connection()?;
    db::query!(conn, "INSERT INTO big (value) VALUES ('web')")
        .insert()
        .await?;
    Ok("added".to_owned())
}

pub fn live_app() -> laravel::Application {
    let connections = ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(5).into(),
    };
    let core = || ModuleMigrations::new().register("core", move_migrations);
    let catalog = || ModuleCatalog::new([]).expect("core only");
    let mysql = MysqlTenancy::new(
        settings(main_server().0, main_server().1, connections),
        catalog(),
        core(),
        ModuleSeeders::new(),
    );
    let tenants = PostgresConnectionSettings::new(connections).with_ssl_mode(SslMode::Prefer);
    let postgres = PostgresTenancy::new(
        PostgresAdminSettings::new("central", CENTRAL_DB, "pg_admin", tenants)
            .with_database_prefix(PREFIX),
        catalog(),
        core(),
    )
    .in_front_of(&mysql);
    let directory = SqliteDirectory::new(&files()).expect("scratch folder");
    let engines = if with_mysql() {
        TenantEngines::new(TenantEngine::MySql).with(TenantEngine::MariaDb)
    } else {
        Ok(TenantEngines::new(TenantEngine::MariaDb))
    };
    let engines = engines
        .and_then(|all| all.with(TenantEngine::postgres(tenants)))
        .and_then(|all| all.with(TenantEngine::sqlite(directory)))
        .expect("every engine once");
    let pools = PoolBudget::new(PoolLimits::new(4, 200, 60).expect("limits"));
    let runtime = TenantJobRuntime::new(postgres.loader(), pools.clone(), connections)
        .with_engine(engines.clone());
    let http = TenantConnection::new(pools, connections).with_engine(engines.clone());
    let store = Arc::new(SqlMaintenanceStore::new("central"));
    let maintenance = MaintenanceCache::new(store, Duration::from_millis(500));
    let resolution = InitializeTenancy::new(
        build(ResolverKind::Domain, ""),
        postgres.backend(),
        postgres.loader(),
        "X-Org",
    )
    .with_maintenance(maintenance);
    laravel::Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(|config, _| {
            let c = &mut config.database.connections;
            let (user, password, host) = parts(main_server().0);
            let at = |scheme: &str, user: &str, password: &str, host: &str, name: &str| {
                ConnectionConfig::new(format!("{scheme}://{user}:{password}@{host}/{name}"))
            };
            c.insert(
                "central".into(),
                at(main_engine().as_str(), &user, &password, &host, CENTRAL_DB),
            );
            if with_mysql() {
                c.insert(
                    "mysql_admin".into(),
                    at("mysql", &user, &password, &host, "mysql"),
                );
            }
            let (user, password, host) = parts(MARIADB);
            c.insert(
                "mariadb_admin".into(),
                at("mariadb", &user, &password, &host, "mysql"),
            );
            let (user, password, endpoint) = parts(POSTGRES);
            let (host, port) = endpoint.rsplit_once(':').expect("a port");
            let options = PostgresOptions::new()
                .host(host)
                .port(port.parse().expect("a port"))
                .username(user)
                .password(password)
                .database("postgres")
                .ssl_mode(SslMode::Prefer);
            c.insert("pg_admin".into(), ConnectionConfig::postgres(options));
            config.database.default = "central".into();
        })
        .with_env("SESSION_DRIVER", "database")
        .with_providers(move |providers| {
            providers.add(TenancyServiceProvider::new().with_http(resolution, http));
        })
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*"]);
        })
        .with_routing(|routing, _| {
            routing.api_prefix("");
            routing.api(|route| {
                route.get("/add", add);
            });
        })
        .with_services(move |app: &mut Registrar| {
            app.instance(laravel_rust_tenancy_pro::TenantFolders::new(files()));
            mysql.register(app);
            postgres.register(app).expect("the same modules");
            if with_mysql() {
                MysqlTenancy::register_move_target(
                    app,
                    settings(MARIADB, "mariadb_admin", connections),
                );
            }
            app.instance(engines);
            app.instance(runtime);
        })
        .create()
}

pub async fn run(conn: &Connection, sql: String) {
    let shown = sql.clone();
    let done = conn.query(AssertSqlSafe(sql)).statement().await;
    done.unwrap_or_else(|error| panic!("{shown}: {error:#}"));
}

async fn names(conn: &Connection, sql: &str) -> Vec<String> {
    let rows: Vec<(String,)> = conn
        .query(AssertSqlSafe(sql.to_owned()))
        .select_as()
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error:#}"));
    rows.into_iter().map(|(name,)| name).collect()
}

/// Every scratch database there is, as `engine:name`, without the central one.
pub async fn databases() -> Vec<String> {
    let mut found = Vec::new();
    for (admin, engine) in admins() {
        let sql = if engine == "pgsql" {
            "SELECT datname::text FROM pg_database WHERE datname LIKE 'tp\\_mv\\_%'"
        } else {
            "SELECT CONVERT(SCHEMA_NAME USING utf8mb4) FROM information_schema.SCHEMATA \
             WHERE SCHEMA_NAME LIKE 'tp\\_mv\\_%'"
        };
        let conn = db::connection(admin).expect("admin connection");
        found.extend(
            names(&conn, sql)
                .await
                .iter()
                .map(|name| format!("{engine}:{name}")),
        );
    }
    sqlite_files(&files(), &mut found);
    found.retain(|name| !name.ends_with(CENTRAL_DB));
    found.sort();
    found
}

fn sqlite_files(folder: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() && entry.file_name() != "backups" {
            sqlite_files(&path, found);
        } else if path.extension().is_some_and(|end| end == "sqlite") {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            found.push(format!("sqlite:{name}"));
        }
    }
}

/// Removes every scratch database and login on the three servers.
pub async fn reset() {
    for (admin, engine) in admins() {
        let conn = db::connection(admin).expect("admin connection");
        if engine == "pgsql" {
            let sql = "SELECT datname::text FROM pg_database WHERE datname LIKE 'tp\\_mv\\_%'";
            for name in names(&conn, sql).await {
                run(&conn, format!("DROP DATABASE \"{name}\" WITH (FORCE)")).await;
            }
            let sql = "SELECT rolname::text FROM pg_roles WHERE rolname LIKE 't_\\_tp\\_mv\\_%'";
            for name in names(&conn, sql).await {
                run(&conn, format!("DROP ROLE \"{name}\"")).await;
            }
            continue;
        }
        let accounts = "SELECT DISTINCT CONVERT(CONCAT('''', User, '''@''', Host, '''') USING \
                        utf8mb4) FROM mysql.db WHERE REPLACE(Db, '\\\\', '') LIKE 'tp\\_mv\\_%'";
        for account in names(&conn, accounts).await {
            run(&conn, format!("DROP USER IF EXISTS {account}")).await;
        }
        let sql = "SELECT CONVERT(SCHEMA_NAME USING utf8mb4) FROM information_schema.SCHEMATA \
                   WHERE SCHEMA_NAME LIKE 'tp\\_mv\\_%'";
        for name in names(&conn, sql).await {
            run(&conn, format!("DROP DATABASE `{name}`")).await;
        }
    }
}

pub async fn prepare() {
    reset().await;
    let admin = db::connection(main_server().1).expect("admin connection");
    run(
        &admin,
        format!("CREATE DATABASE {CENTRAL_DB} CHARACTER SET utf8mb4"),
    )
    .await;
    let mut set = Migrations::default();
    set.add(central_migrations());
    Migrator {
        connection: db::connection("central").expect("central"),
        migrations: &set,
    }
    .migrate(|_| {})
    .await
    .expect("central migrations");
}
