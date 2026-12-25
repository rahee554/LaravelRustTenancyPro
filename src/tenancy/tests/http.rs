//! Work that outlives its request, through the connection middleware of every engine.
//!
//! Offline, MySQL, MariaDB and PostgreSQL are checked by the tenant and the connection the late work
//! has; no query is sent. SQLite also reads its row. The live tests read rows on real servers.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::http::{
    IntoMiddleware, Middleware, MiddlewareGroup, Next, Request, Response, Streamed,
};
use laravel::task;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::middleware::{ConnectionSettings, TenantConnection, TenantContext, TenantEngine};
use crate::pool::{PoolBudget, PoolLimits};
use crate::tenant::Tenant;

mod live;

/// Longer than the request that starts the work.
const LATE: Duration = Duration::from_millis(100);

/// A resolver for tests: the tenant named in `x-test-tenant`.
struct Known(Vec<Tenant>);

impl Middleware for Known {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let name = request.header("x-test-tenant").map(str::to_owned);
        let tenant = self
            .0
            .iter()
            .find(|t| Some(t.id.as_str()) == name.as_deref());
        if let Some(tenant) = tenant.cloned() {
            let context = TenantContext::new(Arc::new(tenant));
            request.extensions_mut().insert(context);
        }
        Ok(next.run(request).await)
    }
}

/// The tenant of the running code, and its row when `rows` is set.
async fn read(rows: bool) -> String {
    let tenant = match current_tenant() {
        Ok(tenant) => tenant,
        // Not in a tenant: say whether a query would reach a database.
        Err(_) if db::default_connection().is_ok() => return format!("LEAK to {}", seen().1),
        Err(_) => return "refused".to_owned(),
    };
    if !rows {
        return tenant.to_string();
    }
    let query = async {
        let conn = db::default_connection()?;
        conn.query("SELECT owner FROM notes")
            .scalar::<String>()
            .await
    };
    match query.await {
        Ok(owner) => format!("{tenant} {}", owner.unwrap_or_default()),
        Err(_) => format!("{tenant} query failed"),
    }
}

fn settings() -> ConnectionSettings {
    ConnectionSettings {
        acquire_timeout: Duration::from_secs(10).into(),
        idle_timeout: Duration::from_secs(60).into(),
    }
}

fn pools() -> PoolBudget {
    PoolBudget::new(PoolLimits::new(2, 20, 5).unwrap())
}

/// Routes whose work goes on after the handler returned. `done` gets what the task read.
fn app(
    tenants: Vec<Tenant>,
    connection: impl IntoMiddleware,
    rows: bool,
    done: Arc<Mutex<Vec<String>>>,
) -> Application {
    let tenancy = MiddlewareGroup::new().with(Known(tenants)).with(connection);
    Application::configure()
        .with_config(|config, _| {
            // Registered but unreachable: late work must not even get a handle to it.
            let central = ConnectionConfig::new("mysql://127.0.0.1:1/central");
            let connections = &mut config.database.connections;
            connections.insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                let spawned = move || {
                    let done = Arc::clone(&done);
                    async move {
                        spawn(async move {
                            task::sleep(LATE).await;
                            let found = read(rows).await;
                            done.lock().unwrap().push(found);
                        })?;
                        Ok::<_, laravel::Error>("started")
                    }
                };
                let wrapped = move || async move {
                    let body = laravel::stream::stream! {
                        task::sleep(LATE).await;
                        yield read(rows).await;
                        yield format!(" / {}", read(rows).await);
                    };
                    Ok::<_, laravel::Error>(Streamed::new(stream(body)?))
                };
                let channel = move || async move {
                    let tenant = hold()?;
                    Ok::<_, laravel::Error>(Streamed::channel(move |sender| {
                        tenant.run(async move {
                            task::sleep(LATE).await;
                            sender.send(read(rows).await).await
                        })
                    }))
                };
                let bare = move || async move {
                    Streamed::new(laravel::stream::stream! { yield read(rows).await; })
                };
                route.get("/spawn", spawned).middleware(tenancy.clone());
                route.get("/stream", wrapped).middleware(tenancy.clone());
                route.get("/channel", channel).middleware(tenancy.clone());
                route.get("/bare", bare).middleware(tenancy);
            });
        })
        .create()
}

/// Waits until `ready`, for ten seconds at most.
async fn until(what: &str, ready: impl Fn() -> bool) {
    for _ in 0..1000 {
        if ready() {
            return;
        }
        task::sleep(Duration::from_millis(10)).await;
    }
    panic!("still waiting: {what}");
}

/// Sends every request for tenants `a` and `b` in turn. The late work must be in its own tenant and
/// give the pool back; the unwrapped stream must reach no database.
async fn check(
    tenants: Vec<Tenant>,
    connection: impl IntoMiddleware,
    pools: &PoolBudget,
    rows: bool,
) {
    let done = Arc::new(Mutex::new(Vec::new()));
    let app = app(tenants, connection, rows, Arc::clone(&done));
    app.scope(async || crate::database::fail_closed::install(&db::manager()).unwrap())
        .await;
    let own = |tenant: &str| match rows {
        true => format!("{tenant} {tenant}"),
        false => tenant.to_owned(),
    };
    for tenant in ["a", "b", "a"] {
        let own = own(tenant);
        for (path, expected) in [
            ("/stream", format!("{own} / {own}")),
            ("/channel", own.clone()),
            ("/bare", "refused".to_owned()),
        ] {
            let response = app.get(path).header("x-test-tenant", tenant).await;
            response.assert_status(200);
            assert_eq!(response.text(), expected, "{path} for {tenant}");
        }
    }
    for tenant in ["a", "b"] {
        let response = app.get("/spawn").header("x-test-tenant", tenant).await;
        response.assert_status(200);
    }
    assert!(done.lock().unwrap().is_empty(), "the requests ended first");
    until("both tasks", || done.lock().unwrap().len() == 2).await;
    let mut found = done.lock().unwrap().clone();
    found.sort();
    assert_eq!(found, [own("a"), own("b")]);
    until("every pool is given back", || pools.stats().leases == 0).await;
}

fn offline() -> Vec<Tenant> {
    ["a", "b"].map(crate::pool::tests::tenant).into()
}

#[laravel::test]
async fn late_work_keeps_its_tenant_on_mysql_and_mariadb() {
    for engine in [TenantEngine::MySql, TenantEngine::MariaDb] {
        let pools = pools();
        let connection = TenantConnection::new(pools.clone(), settings()).with_engine(engine);
        check(offline(), connection, &pools, false).await;
    }
}

#[cfg(feature = "postgres")]
#[laravel::test]
async fn late_work_keeps_its_tenant_on_postgres() {
    use crate::postgres::{PostgresConnectionSettings, PostgresTenantConnection};

    let pools = pools();
    let settings = PostgresConnectionSettings::new(settings());
    let connection = PostgresTenantConnection::new(pools.clone(), settings);
    check(offline(), connection, &pools, false).await;
}

#[cfg(feature = "sqlite")]
#[laravel::test]
async fn late_work_reads_its_own_tenants_rows_on_sqlite() {
    let fixture = crate::run_each::fixtures::Fixture::new(&["a", "b"], 5);
    let engine = fixture
        .runtime
        .engine()
        .expect("the fixture sets it")
        .clone();
    let connection = TenantConnection::new(fixture.pools.clone(), settings()).with_engine(engine);
    check(offline(), connection, &fixture.pools, true).await;
}
