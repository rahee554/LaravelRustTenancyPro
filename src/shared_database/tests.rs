//! Shared-database mode without a server: every engine and every answer of the setup query, the SQL
//! that is generated, and the refusals over HTTP. The live run is `tests/shared_database_live.rs`.

use std::sync::atomic::AtomicUsize;

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Endpoint};
use laravel::db::Driver;
use laravel::http::Middleware;
use laravel::testing::MakesHttpRequests;
use laravel::time::ExactDuration;

use super::*;
use crate::middleware::{ConnectionSettings, TenantConnection, TenantContext, TenantEngine};
use crate::pool::{PoolBudget, PoolLimits};
use crate::postgres::PostgresConnectionSettings;
use crate::queue::{JobPolicy, run_in_tenant};
use crate::tenant::{Tenant, TenantId, TenantStatus};

fn shared_tenant(status: TenantStatus) -> Tenant {
    Tenant::shared(TenantId::new("acme").unwrap(), status)
}

fn timeouts() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    }
}

#[test]
fn every_engine_but_postgres_is_refused_by_name() {
    assert_eq!(postgres_only(Driver::Postgres), Ok(()));
    for driver in [Driver::MySql, Driver::MariaDb, Driver::Sqlite] {
        let refused = postgres_only(driver).unwrap_err();
        assert_eq!(refused, SharedDatabaseError::Engine(driver));
        assert!(refused.to_string().contains(&driver.to_string()));
    }
}

#[test]
fn only_the_answer_with_the_right_tenant_is_accepted() {
    use SharedDatabaseError::{BypassLogin, OtherTenant};
    for (answer, tenant, expected) in [
        (Some("ok:acme"), "acme", Ok(())),
        (Some("ok:other"), "acme", Err(OtherTenant)),
        (Some("ok:"), "acme", Err(OtherTenant)),
        (Some("ok:acme2"), "acme", Err(OtherTenant)),
        (Some("acme"), "acme", Err(OtherTenant)),
        (Some("other"), "acme", Err(OtherTenant)),
        (Some("bypass"), "acme", Err(BypassLogin)),
        (Some(""), "acme", Err(OtherTenant)),
        (None, "acme", Err(OtherTenant)),
        // Tenants may be called like the other answers.
        (Some("ok:bypass"), "bypass", Ok(())),
        (Some("bypass"), "bypass", Err(BypassLogin)),
        (Some("other"), "other", Err(OtherTenant)),
    ] {
        assert_eq!(entered(answer, tenant), expected, "{answer:?} {tenant}");
    }
}

#[test]
fn every_problem_has_its_own_text_and_an_unknown_one_still_counts() {
    let codes = [
        "login",
        "session",
        "member",
        "owner",
        "temporary",
        "create",
        "writable",
        "unprotected",
        "excess",
        "reference",
        "function",
    ];
    let mut texts: Vec<String> = codes.iter().map(|code| sql::explain(code, "x")).collect();
    for (code, text) in codes.iter().zip(&texts) {
        assert!(sql::PROBLEMS.contains(&format!("'{code}'")), "{code}");
        assert!(!text.contains("unknown"), "{code}");
    }
    texts.push(sql::explain("new one", "x"));
    let all = texts.len();
    texts.sort();
    texts.dedup();
    assert_eq!(texts.len(), all);
}

#[test]
fn a_protected_table_forces_both_policies_and_gives_only_row_rights() {
    let statements = sql::protect("orders", "app_shared").unwrap();
    let text = statements.join(";\n");
    assert!(text.contains("ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY"));
    let condition =
        "(tenant_id = NULLIF(pg_catalog.current_setting('tenancy_pro.tenant_id', true), ''))";
    for kind in ["PERMISSIVE", "RESTRICTIVE"] {
        let policy = statements
            .iter()
            .find(|s| s.contains(&format!("AS {kind} FOR ALL TO PUBLIC")))
            .unwrap();
        assert!(policy.ends_with(&format!("USING {condition} WITH CHECK {condition}")));
    }
    assert!(text.contains("REVOKE ALL ON \"orders\" FROM PUBLIC, \"app_shared\""));
    assert!(text.contains("GRANT SELECT, INSERT, UPDATE, DELETE ON \"orders\" TO \"app_shared\""));
    for never in ["TRUNCATE", "TRIGGER", "ALL ON ALL", "GRANT ALL", "NO FORCE"] {
        assert!(!text.contains(never), "{never}");
    }
    // One setting name everywhere: a typo in one place would open or close every table.
    assert!(sql::CONDITION.contains("'tenancy_pro.tenant_id', true"));
    assert_eq!(sql::ENTER.matches("'tenancy_pro.tenant_id'").count(), 2);
    assert!(
        sql::ENTER.contains("$1::text, true)"),
        "for one transaction"
    );
}

#[test]
fn names_that_could_change_the_sql_are_refused() {
    let long = "a".repeat(64);
    for bad in [
        "", "a b", "a\"b", "a'b", "a;b", "a$b", "a\\b", "a\nb", &long,
    ] {
        assert!(sql::protect(bad, "app").is_err(), "table {bad:?}");
        assert!(sql::protect("orders", bad).is_err(), "login {bad:?}");
    }
}

/// Even a caller that forgets the check cannot open a database for a shared tenant.
#[test]
fn no_engine_builds_a_connection_for_a_shared_tenant() {
    let tenant = shared_tenant(TenantStatus::Active);
    let engines = [
        TenantEngine::MySql,
        TenantEngine::MariaDb,
        #[cfg(feature = "sqlite")]
        TenantEngine::sqlite(
            crate::sqlite::SqliteDirectory::new(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
                .unwrap(),
        ),
    ];
    for engine in engines {
        let config = engine.connection_config(&timeouts(), &tenant, 1);
        assert!(config.is_err(), "{engine:?}");
    }
    let postgres = PostgresConnectionSettings::new(timeouts());
    assert!(postgres.connection_config(&tenant, 1).is_err());
}

/// The job of the guide, before and after its tenant got its own database. The refusal comes first,
/// before the connection is looked at, so nothing can reach the old rows.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_job_of_a_tenant_with_its_own_database_is_refused() {
    let _serial = crate::middleware::test_support::serial();
    let run = async |tenant: Tenant, connection: &str| {
        let shared = SharedDatabase::new(DefaultConnection::new(connection).unwrap());
        let load = |_| async move { Ok::<_, std::convert::Infallible>(Some(tenant)) };
        run_in_tenant(
            Some("acme"),
            JobPolicy::default(),
            load,
            |context| async move {
                let scope = TenantScope::of(&context).unwrap();
                let work = shared.run(&scope, async |_tx| -> laravel::Result<()> {
                    panic!("the work must not run")
                });
                let refused = work.await.unwrap_err();
                refused.downcast_ref::<SharedDatabaseError>().cloned()
            },
        )
        .await
        .unwrap()
    };
    // Still shared: the scope is accepted, and the next check refuses the connection.
    let shared = shared_tenant(TenantStatus::Active);
    assert_eq!(
        run(shared, "on_mysql").await,
        Some(SharedDatabaseError::Engine(Driver::MySql))
    );
    for connection in ["on_mysql", "with_reader", "not_there"] {
        let own = crate::pool::tests::tenant("acme");
        let refused = run(own, connection).await;
        assert_eq!(
            refused,
            Some(SharedDatabaseError::NotShared),
            "{connection}"
        );
    }
}

/// The tenant of the request: `x-shared` is a shared one, `x-own` one with its own database.
struct Resolver;

impl Middleware for Resolver {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let tenant = match (request.header("x-shared"), request.header("x-own")) {
            (Some("suspended"), _) => shared_tenant(TenantStatus::Suspended),
            (Some(_), _) => shared_tenant(TenantStatus::Active),
            (None, Some(id)) => crate::pool::tests::tenant(id),
            (None, None) => return Ok(next.run(request).await),
        };
        let context = TenantContext::new(Arc::new(tenant));
        request.extensions_mut().insert(context);
        Ok(next.run(request).await)
    }
}

static HANDLED: AtomicUsize = AtomicUsize::new(0);

async fn probe() -> String {
    HANDLED.fetch_add(1, Ordering::SeqCst);
    db::manager().default_connection_name()
}

/// `/none` has no shared database, the other paths have one that is not PostgreSQL or is missing.
fn create() -> Application {
    let tenancy = || {
        let limits = PoolLimits::new(1, 10, 10).unwrap();
        TenantConnection::new(PoolBudget::new(limits), timeouts())
    };
    let shared = |name: &str| SharedDatabase::new(DefaultConnection::new(name).unwrap());
    let routes = [
        ("/none", tenancy()),
        ("/mysql", tenancy().with_shared_database(shared("on_mysql"))),
        (
            "/mariadb",
            tenancy().with_shared_database(shared("on_mariadb")),
        ),
        (
            "/missing",
            tenancy().with_shared_database(shared("not_there")),
        ),
    ];
    Application::configure()
        .with_config(|config, _| {
            let connections = &mut config.database.connections;
            for (name, url) in [
                ("on_mysql", "mysql://app:shared-pw@127.0.0.1:1/x"),
                ("on_mariadb", "mariadb://app:shared-pw@127.0.0.1:1/x"),
            ] {
                connections.insert(name.into(), ConnectionConfig::new(url));
            }
            let postgres = ConnectionConfig::new("postgres://app:shared-pw@127.0.0.1:1/x");
            connections.insert("on_postgres".into(), postgres.clone());
            let reader = Endpoint::new("postgres://strong:shared-pw@127.0.0.1:1/x");
            connections.insert("with_reader".into(), postgres.read(reader));
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                for (path, tenancy) in routes {
                    route
                        .get(path, probe)
                        .middleware(Resolver)
                        .middleware(tenancy);
                }
            });
        })
        .create()
}

/// The checks look at the writer's login only, so a reader is refused before anything connects.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_connection_with_a_read_endpoint_is_refused() {
    let _serial = crate::middleware::test_support::serial();
    let shared = |name: &str| SharedDatabase::new(DefaultConnection::new(name).unwrap());
    assert!(shared("on_postgres").connection().is_ok());
    let refused = shared("with_reader").problems().await.unwrap_err();
    assert_eq!(
        refused.downcast_ref::<SharedDatabaseError>(),
        Some(&SharedDatabaseError::ReadEndpoint)
    );
    assert!(refused.to_string().contains("`read` endpoint"));
    assert!(!refused.to_string().contains("shared-pw"));
}

// The std lock is held across awaits on purpose: it keeps the tests that boot an app serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_shared_tenant_is_refused_without_a_shared_postgres(app: Application) {
    let _serial = crate::middleware::test_support::serial();
    let before = HANDLED.load(Ordering::SeqCst);
    for path in ["/none", "/mysql", "/mariadb", "/missing"] {
        let refused = app.get(path).header("x-shared", "active").await;
        refused.assert_status(500);
        assert!(!refused.text().contains("shared-pw"));
        let suspended = app.get(path).header("x-shared", "suspended").await;
        suspended.assert_status(404);
        app.get(path).await.assert_status(404);
    }
    assert_eq!(HANDLED.load(Ordering::SeqCst), before, "no handler ran");

    // A tenant with its own database is served as before.
    for path in ["/none", "/mysql"] {
        let served = app.get(path).header("x-own", "globex").await;
        served.assert_status(200);
        assert_eq!(served.text(), "tenant:globex");
    }
}
