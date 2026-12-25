//! The same requests on a real server, with a scratch database per tenant (`tp_ctx_a`,
//! `tp_ctx_b`), dropped before and after. The URL and its password are never printed.
//!
//! - MySQL or MariaDB: `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/db`
//! - PostgreSQL (feature `postgres`): `TENANCY_PG_URL=postgres://user:password@host:port/postgres`,
//!   with `?sslmode=disable` for a server without TLS

use laravel::db::AssertSqlSafe;

use super::*;
use crate::tenant::{DatabaseName, TenantDatabase, TenantStatus};
use crate::{Secret, TenantId};

/// The parts of `scheme://user:password@endpoint/database?query`. Not `Debug`: it has the password.
struct Server {
    scheme: String,
    user: String,
    password: String,
    endpoint: String,
    database: String,
    query: String,
}

impl Server {
    fn from_env(name: &str) -> Self {
        let url = std::env::var(name).unwrap_or_else(|_| panic!("set {name} to run this test"));
        let part = |found: Option<(&str, &str)>| {
            let (left, right) = found.unwrap_or_else(|| panic!("{name} has a part missing"));
            (left.to_owned(), right.to_owned())
        };
        let (scheme, rest) = part(url.split_once("://"));
        let (path, query) = match rest.split_once('?') {
            Some((path, query)) => (path.to_owned(), format!("?{query}")),
            None => (rest.clone(), String::new()),
        };
        let (host, database) = part(path.rsplit_once('/'));
        let (login, endpoint) = part(host.rsplit_once('@'));
        let (user, password) = part(login.split_once(':'));
        Self {
            scheme,
            user,
            password,
            endpoint,
            database,
            query,
        }
    }

    fn url(&self, database: &str) -> String {
        format!(
            "{}://{}:{}@{}/{database}{}",
            self.scheme, self.user, self.password, self.endpoint, self.query
        )
    }

    fn tenant(&self, id: &str) -> Tenant {
        let database = TenantDatabase::new(
            self.endpoint.clone(),
            DatabaseName::new(format!("tp_ctx_{id}")).unwrap(),
            self.user.clone(),
            Secret::new(self.password.clone()),
        );
        Tenant {
            id: TenantId::new(id).unwrap(),
            status: TenantStatus::Active,
            database,
        }
    }

    /// Runs `sql` on `database` through a connection of its own.
    async fn run(&self, database: &str, sql: String) {
        let name = format!("setup-{database}");
        let config = ConnectionConfig::new(self.url(database));
        db::manager().add_connection(name.clone(), config);
        let conn = db::connection(&name).unwrap();
        let done = conn.query(AssertSqlSafe(sql)).statement().await;
        db::manager().remove_connection(&name);
        done.unwrap_or_else(|e| panic!("setup on {database}: {e}"));
    }

    async fn drop_all(&self) {
        for tenant in ["a", "b"] {
            // PostgreSQL refuses to drop a database that a pool of the test is still closing.
            let force = match self.scheme.starts_with("postgres") {
                true => " WITH (FORCE)",
                false => "",
            };
            let sql = format!("DROP DATABASE IF EXISTS tp_ctx_{tenant}{force}");
            self.run(&self.database, sql).await;
        }
    }

    async fn create_all(&self) {
        self.drop_all().await;
        for tenant in ["a", "b"] {
            let name = format!("tp_ctx_{tenant}");
            self.run(&self.database, format!("CREATE DATABASE {name}"))
                .await;
            self.run(&name, "CREATE TABLE notes (owner VARCHAR(32))".to_owned())
                .await;
            let sql = format!("INSERT INTO notes (owner) VALUES ('{tenant}')");
            self.run(&name, sql).await;
        }
    }

    fn tenants(&self) -> Vec<Tenant> {
        ["a", "b"].map(|id| self.tenant(id)).into()
    }
}

/// An application for the setup, with no connection of its own.
fn setup() -> Application {
    Application::configure().create()
}

#[laravel::test(app = setup)]
#[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn live_mysql_late_work_reads_its_own_tenants_rows() {
    let server = Server::from_env("TENANCY_PRO_TEST_MYSQL_URL");
    server.create_all().await;
    let name = "setup-version";
    db::manager().add_connection(name, ConnectionConfig::new(server.url(&server.database)));
    let version = db::connection(name)
        .unwrap()
        .query("SELECT VERSION()")
        .scalar::<String>()
        .await
        .unwrap()
        .unwrap_or_default();
    let engine = if version.contains("MariaDB") {
        TenantEngine::MariaDb
    } else {
        TenantEngine::MySql
    };
    let pools = pools();
    let connection = TenantConnection::new(pools.clone(), settings()).with_engine(engine);
    check(server.tenants(), connection, &pools, true).await;
    server.drop_all().await;
}

#[cfg(feature = "postgres")]
#[laravel::test(app = setup)]
#[ignore = "needs a live PostgreSQL server: set TENANCY_PG_URL"]
async fn live_postgres_late_work_reads_its_own_tenants_rows() {
    use laravel::config::database::SslMode;

    use crate::postgres::{PostgresConnectionSettings, PostgresTenantConnection};

    let server = Server::from_env("TENANCY_PG_URL");
    server.create_all().await;
    let mode = if server.query.contains("sslmode=disable") {
        SslMode::Disable
    } else {
        SslMode::Prefer
    };
    let pools = pools();
    let settings = PostgresConnectionSettings::new(settings()).with_ssl_mode(mode);
    let connection = PostgresTenantConnection::new(pools.clone(), settings);
    check(server.tenants(), connection, &pools, true).await;
    server.drop_all().await;
}
