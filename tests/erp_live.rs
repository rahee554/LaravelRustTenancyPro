//! The example of `docs/MODULES.md` on live MySQL 8, MariaDB and PostgreSQL: the same steps as the
//! SQLite test. Use a throw-away server and a login that may create databases (and, on PostgreSQL,
//! roles).
//!
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database cargo test --features
//! mysql --test erp_live -- --ignored on_mysql` (the same for MariaDB, with its URL)
//!
//! `TENANCY_PG_URL=postgres://user:password@host:port/postgres?sslmode=disable cargo test
//! --features postgres --test erp_live -- --ignored on_postgresql`
//!
//! It makes and drops the databases `tp_erp_central` and `tp_erp_t_*` and, on PostgreSQL, their
//! roles, each by its exact name. The URL is never printed.

#![cfg(any(feature = "mysql", feature = "postgres"))]

use std::time::Duration;

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::container::Registrar;
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel_rust_tenancy_pro as tp;
use laravel_rust_tenancy_pro::backend::BoxFuture;
use laravel_rust_tenancy_pro::{
    AppModules, ConnectionSettings, TenancyServiceProvider, TenantEngine,
};

mod erp;

const CENTRAL: &str = "tp_erp_central";
const SETUP: &str = "tp_erp_setup";

/// A server from a URL. It holds the password, so it is never `Debug`.
#[derive(Clone)]
struct Server {
    /// `scheme://user:password@host:port`.
    base: String,
    database: String,
    /// `?sslmode=..`, or empty.
    query: String,
}

impl Server {
    fn from_env(variable: &str) -> Self {
        let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable}"));
        let (url, query) = match url.split_once('?') {
            Some((url, query)) => (url.to_owned(), format!("?{query}")),
            None => (url, String::new()),
        };
        let (base, database) = url.rsplit_once('/').expect("a URL that names a database");
        Self {
            base: base.to_owned(),
            database: database.to_owned(),
            query,
        }
    }

    fn on(&self, database: &str) -> ConnectionConfig {
        ConnectionConfig::new(format!("{}/{database}{}", self.base, self.query))
    }

    /// User, password (decoded) and `host:port`.
    fn parts(&self) -> (String, String, String) {
        let rest = self.base.split_once("://").expect("a scheme").1;
        let (login, endpoint) = rest.rsplit_once('@').expect("credentials in the URL");
        let (user, password) = login.split_once(':').expect("user:password");
        (decode(user), decode(password), endpoint.to_owned())
    }

    /// An application with the server, the central database and what `register` adds. `admin` is
    /// one more connection.
    fn app(
        &self,
        admin: Option<(&'static str, ConnectionConfig)>,
        register: impl FnOnce(&mut Registrar) + Send + 'static,
    ) -> Application {
        let server = self.clone();
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SESSION_DRIVER", "database")
            .with_config(move |config, _| {
                let connections = &mut config.database.connections;
                connections.insert(SETUP.into(), server.on(&server.database));
                connections.insert("central".into(), server.on(CENTRAL));
                if let Some((name, admin)) = admin {
                    connections.insert(name.into(), admin);
                }
                config.database.default = "central".into();
            })
            .with_providers(|providers| {
                providers.add(TenancyServiceProvider::new());
            })
            .with_services(register)
            .create()
    }

    /// Runs these on the server itself; with `must`, each has to work.
    async fn run(&self, statements: Vec<String>, must: bool) {
        let app = self.app(None, |_| {});
        app.scope(async || {
            let server = db::connection(SETUP).expect("the server");
            for statement in statements {
                let done = server.query(AssertSqlSafe(statement)).unprepared().await;
                assert!(done.is_ok() || !must, "a statement of the setup failed");
            }
            server.disconnect();
        })
        .await;
    }
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(hex.unwrap_or(bytes[at]));
        at += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).expect("a UTF-8 login")
}

fn timeouts() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(30).into(),
    }
}

/// The tenant's database with the login of the URL.
fn open<'a>(server: &'a Server, id: &'a str) -> BoxFuture<'a, Connection> {
    let config = server.on(&format!("{}{id}", erp::PREFIX));
    Box::pin(async move {
        db::manager()
            .connect(config)
            .expect("the tenant's database")
    })
}

/// The databases this test makes.
fn databases() -> impl Iterator<Item = String> {
    let tenants = erp::TENANTS.iter().map(|id| format!("{}{id}", erp::PREFIX));
    tenants.chain([CENTRAL.to_owned()])
}

#[cfg(feature = "mysql")]
mod mysql {
    use laravel_rust_tenancy_pro::Secret;
    use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};

    use super::*;

    struct Mysql {
        server: Server,
        mariadb: bool,
    }

    impl erp::Stage for Mysql {
        fn app(&self, modules: AppModules) -> Application {
            let (username, password, host) = self.server.parts();
            let defaults = ServerDefaults {
                host,
                username,
                password: Secret::new(password),
            };
            let settings = MysqlSettings::new("central", CENTRAL, defaults, timeouts());
            let settings = settings.expect("settings");
            let engine = if self.mariadb {
                TenantEngine::MariaDb
            } else {
                TenantEngine::MySql
            };
            self.server.app(None, move |app| {
                app.instance(engine);
                let (catalog, seeders) = (modules.catalog, modules.seeders);
                MysqlTenancy::new(settings, catalog, modules.migrations, seeders).register(app);
            })
        }

        fn tenant<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Connection> {
            open(&self.server, id)
        }
    }

    #[laravel::test]
    #[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
    async fn the_example_works_on_mysql_and_mariadb() {
        let server = Server::from_env("TENANCY_PRO_TEST_MYSQL_URL");
        let drops = || {
            databases()
                .map(|db| format!("DROP DATABASE IF EXISTS `{db}`"))
                .collect()
        };
        server.run(drops(), true).await;
        server
            .run(vec![format!("CREATE DATABASE `{CENTRAL}`")], true)
            .await;
        let version = server
            .app(None, |_| {})
            .scope(async || {
                let conn = db::connection(SETUP).expect("the server");
                let version = conn.query("SELECT VERSION()").scalar::<String>().await;
                conn.disconnect();
                version.expect("answers").unwrap_or_default()
            })
            .await;
        let stage = Mysql {
            server: server.clone(),
            mariadb: version.contains("MariaDB"),
        };
        erp::run(&stage).await;
        server.run(drops(), true).await;
    }
}

#[cfg(feature = "postgres")]
mod postgresql {
    use laravel::config::database::{PostgresOptions, SslMode};
    use laravel_rust_tenancy_pro::postgres::{
        PostgresAdminSettings, PostgresConnectionSettings, PostgresTenancy, split_pg_endpoint,
    };

    use super::*;

    /// The administrator's connection, which needs typed options.
    const ADMIN: &str = "tp_erp_admin";

    struct Postgres(Server);

    impl Postgres {
        fn ssl(&self) -> SslMode {
            let query = self.0.query.trim_start_matches('?');
            let mode = query
                .split('&')
                .find_map(|pair| pair.strip_prefix("sslmode="));
            mode.map_or(SslMode::Prefer, |mode| mode.parse().expect("an sslmode"))
        }
    }

    impl erp::Stage for Postgres {
        fn app(&self, modules: AppModules) -> Application {
            let (user, password, endpoint) = self.0.parts();
            let (host, port) = split_pg_endpoint(&endpoint).expect("host:port");
            let options = PostgresOptions::new()
                .host(host)
                .port(port)
                .username(user)
                .password(password)
                .database(self.0.database.clone())
                .ssl_mode(self.ssl());
            let tenants = PostgresConnectionSettings::new(timeouts()).with_ssl_mode(self.ssl());
            let admin = Some((ADMIN, ConnectionConfig::postgres(options)));
            self.0.app(admin, move |app| {
                app.instance(TenantEngine::postgres(tenants));
                let settings = PostgresAdminSettings::new("central", CENTRAL, ADMIN, tenants)
                    .with_database_prefix(erp::PREFIX);
                PostgresTenancy::new(settings, modules.catalog, modules.migrations)
                    .with_seeders(modules.seeders)
                    .register(app)
                    .expect("one stack");
            })
        }

        fn tenant<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Connection> {
            open(&self.0, id)
        }
    }

    #[laravel::test]
    #[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
    async fn the_example_works_on_postgresql() {
        let server = Server::from_env("TENANCY_PG_URL");
        let drop_all = async || {
            let drop = |db| format!("DROP DATABASE IF EXISTS \"{db}\" WITH (FORCE)");
            server.run(databases().map(drop).collect(), true).await;
            let roles = databases().flat_map(|db| {
                ["tr", "tq"].map(|role| format!("DROP ROLE IF EXISTS \"{role}_{db}\""))
            });
            server.run(roles.collect(), true).await;
        };
        drop_all().await;
        server
            .run(vec![format!("CREATE DATABASE \"{CENTRAL}\"")], true)
            .await;
        erp::run(&Postgres(server.clone())).await;
        drop_all().await;
    }
}
