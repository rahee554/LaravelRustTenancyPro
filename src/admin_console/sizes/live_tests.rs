//! On a live PostgreSQL server: a table held by someone else (a running migration) leaves no
//! session of the tenant's login behind. Use a throw-away server and a login that may create
//! databases and roles: `TENANCY_PG_URL=postgres://user:password@host:port/database`.

use std::time::{Duration, Instant};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SslMode};
use laravel::db::{self, AssertSqlSafe};

use crate::config::TenancyConfig;
use crate::middleware::{ConnectionSettings, TenantEngine, TenantEngines};
use crate::ops::usage::{EngineMeter, SPLIT_LIMIT};
use crate::postgres::PostgresConnectionSettings;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, Tenant, TenantDatabase, TenantId, TenantStatus};

const DATABASE: &str = "tp_sizes_live";
const ROLE: &str = "tp_sizes_meter";
const PASSWORD: &str = "made-up-sizes-password";

async fn run(url: &str, sql: String) {
    let conn = db::manager()
        .connect(ConnectionConfig::new(url))
        .expect("a connection");
    let done = conn.query(AssertSqlSafe(sql)).statement().await;
    conn.close().await;
    done.expect("the setup statement runs");
}

async fn sessions(url: &str) -> i64 {
    let conn = db::manager()
        .connect(ConnectionConfig::new(url))
        .expect("a connection");
    let count = conn
        .query("SELECT count(*) FROM pg_stat_activity WHERE usename = 'tp_sizes_meter'")
        .scalar::<i64>()
        .await;
    conn.close().await;
    count.expect("counts").expect("a number")
}

#[laravel::test]
#[ignore = "needs live PostgreSQL: set TENANCY_PG_URL"]
async fn a_held_table_lock_leaves_no_session_behind() {
    let url = std::env::var("TENANCY_PG_URL").expect("set TENANCY_PG_URL to run this test");
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let (server, _) = path.rsplit_once('/').expect("a URL that names a database");
    let (_, endpoint) = server.rsplit_once('@').expect("a URL with a login");
    let suffix = if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    let scratch = format!("{server}/{DATABASE}{suffix}");
    let mode = if query.contains("sslmode=disable") {
        SslMode::Disable
    } else {
        SslMode::Prefer
    };
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .create();
    app.scope(async || {
        run(
            &url,
            format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
        )
        .await;
        run(&url, format!("DROP ROLE IF EXISTS {ROLE}")).await;
        run(
            &url,
            format!("CREATE ROLE {ROLE} LOGIN PASSWORD '{PASSWORD}'"),
        )
        .await;
        run(&url, format!("CREATE DATABASE {DATABASE}")).await;
        run(
            &scratch,
            "CREATE TABLE held (id bigint PRIMARY KEY)".to_owned(),
        )
        .await;

        let settings = ConnectionSettings::from_config(&TenancyConfig::default());
        let engine =
            TenantEngine::Postgres(PostgresConnectionSettings::new(settings).with_ssl_mode(mode));
        let id = TenantId::new("held").expect("an id");
        let name = DatabaseName::new(DATABASE).expect("a name");
        let database = TenantDatabase::new(endpoint, name, ROLE, Secret::new(PASSWORD));
        let tenant = Tenant {
            id: id.clone(),
            status: TenantStatus::Active,
            database: database.clone(),
        };
        let inspected = engine
            .connection_config(&settings, &tenant, 1)
            .expect("a config");
        let meter = EngineMeter::new(Some(TenantEngines::new(engine)), settings);

        let holder = db::manager()
            .connect(ConnectionConfig::new(scratch.as_str()))
            .expect("a connection");
        holder
            .transaction(async |_| {
                holder
                    .query("LOCK TABLE held IN ACCESS EXCLUSIVE MODE")
                    .statement()
                    .await?;
                let started = Instant::now();
                let mut detail = meter.total(&id, &database).await.expect("the total");
                meter.split(&id, &database, &mut detail, SPLIT_LIMIT).await;
                assert!(
                    detail.bytes > 0 && detail.data_bytes.is_none(),
                    "{detail:?}"
                );
                assert!(meter.relations(&id, &database).await.is_err());
                // It reads catalogs only, so the lock does not stop it; no session may stay.
                let _ = crate::inspect::inspect(inspected, Duration::from_secs(5)).await;
                assert!(started.elapsed() < Duration::from_secs(15));
                // The lock is still held: anything still waiting for it would be counted.
                let mut left = sessions(&url).await;
                for _ in 0..30 {
                    if left == 0 {
                        break;
                    }
                    let pause = std::future::pending::<()>();
                    let _ = laravel::task::timeout(Duration::from_millis(100), pause).await;
                    left = sessions(&url).await;
                }
                assert_eq!(left, 0);
                Ok::<_, laravel::Error>(())
            })
            .await
            .expect("the lock");
        holder.close().await;
        run(
            &url,
            format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
        )
        .await;
        run(&url, format!("DROP ROLE IF EXISTS {ROLE}")).await;
    })
    .await;
}
