//! The central table on a live server. Each test makes and drops the scratch database
//! `tp_tenant_auth`, so use a throw-away server and a login that may create databases:
//! `TENANCY_PRO_TEST_MYSQL_URL=mysql://user:password@host:port/database` (a MariaDB server with
//! `mariadb://`), or with the `postgres` feature `TENANCY_PG_URL`. Without the variable a test
//! fails rather than pass unproven.

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel::testing::MakesConsoleRequests;

use super::token;
use crate::impersonation::Purpose;
use crate::tenant::TenantId;
use crate::tenant_auth::{TenancySignInProvider, store};

const SCRATCH: &str = "tp_tenant_auth";

fn live_app(variable: &str) -> Application {
    let url = std::env::var(variable).unwrap_or_else(|_| panic!("set {variable} to run this test"));
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let (server, _) = path.rsplit_once('/').expect("a URL that names a database");
    let mut scratch = format!("{server}/{SCRATCH}");
    if !query.is_empty() {
        scratch = format!("{scratch}?{query}");
    }
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_config(move |config, _| {
            let connections = &mut config.database.connections;
            connections.insert("setup".into(), ConnectionConfig::new(url.clone()));
            connections.insert("central".into(), ConnectionConfig::new(scratch.clone()));
            config.database.default = "central".into();
        })
        .with_providers(|providers| {
            providers.add(TenancySignInProvider::new());
        })
        .create()
}

/// Unprepared: PostgreSQL refuses `CREATE DATABASE` and `DROP DATABASE` in a transaction block.
async fn run(conn: &Connection, sql: &str) {
    let query = conn.query(AssertSqlSafe(sql.to_owned())).unprepared();
    query.await.unwrap();
}

async fn used_once_and_ended_once(app: Application, force: &str) {
    app.scope(async || {
        let setup = db::connection("setup").unwrap();
        run(&setup, &format!("DROP DATABASE IF EXISTS {SCRATCH}")).await;
        run(&setup, &format!("CREATE DATABASE {SCRATCH}")).await;
    })
    .await;
    app.command("migrate --database=central")
        .await
        .assert_successful();
    app.scope(async || {
        let conn = db::connection("central").unwrap();
        let row = token(&"S".repeat(24), "acme", Purpose::Impersonation);
        store::insert(&conn, &row, 900).await.unwrap();
        // Eight at the same moment: one wins.
        let tries = (0..8).map(|_| store::mark_used(&conn, &row, 950, Some(4_000)));
        let tries = futures_util::future::join_all(tries).await;
        let won = tries.into_iter().filter(|won| matches!(won, Ok(true)));
        assert_eq!(won.count(), 1);
        let (acme, globex) = (
            TenantId::new("acme").unwrap(),
            TenantId::new("globex").unwrap(),
        );
        assert_eq!(store::live(&conn, &acme, 960).await.unwrap().len(), 1);
        assert_eq!(store::live(&conn, &globex, 960).await.unwrap().len(), 0);
        // The selector is compared by exact bytes: another case is another token.
        let lower = row.selector.to_lowercase();
        assert!(store::find(&conn, &lower).await.unwrap().is_none());
        assert!(
            !store::end(&conn, &row.selector, &globex, "x", 960)
                .await
                .unwrap()
        );
        assert!(
            store::end(&conn, &row.selector, &acme, "x", 960)
                .await
                .unwrap()
        );
        assert!(
            !store::end(&conn, &row.selector, &acme, "x", 960)
                .await
                .unwrap()
        );
        let setup = db::connection("setup").unwrap();
        run(&setup, &format!("DROP DATABASE IF EXISTS {SCRATCH}{force}")).await;
    })
    .await;
}

#[laravel::test]
#[ignore = "needs live MySQL or MariaDB: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn mysql_uses_a_token_once_and_ends_an_impersonation_once() {
    used_once_and_ended_once(live_app("TENANCY_PRO_TEST_MYSQL_URL"), "").await;
}

#[cfg(feature = "postgres")]
#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn postgres_uses_a_token_once_and_ends_an_impersonation_once() {
    used_once_and_ended_once(live_app("TENANCY_PG_URL"), " WITH (FORCE)").await;
}
