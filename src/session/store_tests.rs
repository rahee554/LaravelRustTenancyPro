//! Where the session store runs, with the provider's real `web` group wiring.
//!
//! No MySQL server is available to the tests, so the store is a test double registered as a
//! custom session driver (`Drivers::extend`, `laravel-rust-http-0.5.0/src/session/drivers.rs:49`).
//! On every read, write and destroy it resolves its connection exactly as the framework's
//! `database` store does with no `SESSION_CONNECTION`: `DatabaseManager::default_connection`
//! (`laravel-rust-0.5.0/src/session/database.rs:50-57`, `laravel-rust-database-0.5.0/src/db.rs:
//! 372-374`), which only resolves a handle and opens nothing. The connection name it records is
//! therefore the connection the `database` store would have written the session row to. A custom
//! driver is refused in strict mode, so these apps turn strict mode off; the wiring under test is
//! the same either way.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use laravel::Application;
use laravel::container::{Container, Registrar};
use laravel::db;
use laravel::foundation::ServiceProvider;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::session::{Identity, Session, SessionStore, Write};
use laravel::testing::MakesHttpRequests;
use laravel::time::ExactDuration;

use crate::domain::CentralDomains;
use crate::middleware::test_support::serial;
use crate::middleware::{ConnectionSettings, TenantConnection, TenantContext};
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, PoolLimits};
use crate::provider::TenancyServiceProvider;
use crate::routes::tenant_only;
use crate::tenant::TenantId;

/// `(operation, connection name)` for every store call, in order.
static CALLS: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());
static ROWS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
static POOLS: LazyLock<PoolBudget> =
    LazyLock::new(|| PoolBudget::new(PoolLimits::new(3, 300, 100).unwrap()));

fn calls() -> Vec<(&'static str, String)> {
    CALLS.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Records the connection the framework's `database` store would use, then acts as a map.
struct ProbeStore;

impl ProbeStore {
    /// Records the default connection's name first, so a call outside the tenant scope is
    /// recorded even when that connection is not defined in the test environment, then resolves
    /// the handle the way the `database` store does (an undefined name is an error there too).
    fn record(operation: &'static str) -> laravel::Result<()> {
        let manager = db::manager();
        let name = manager.default_connection_name();
        CALLS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((operation, name.clone()));
        assert_eq!(manager.default_connection()?.name(), name);
        Ok(())
    }

    fn rows() -> std::sync::MutexGuard<'static, HashMap<String, String>> {
        ROWS.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SessionStore for ProbeStore {
    async fn read(&self, id: &str, _lifetime: Duration) -> laravel::Result<Option<String>> {
        Self::record("read")?;
        Ok(Self::rows().get(id).cloned())
    }

    async fn write(
        &self,
        id: &str,
        payload: String,
        _lifetime: Duration,
        _identity: &Identity,
        _write: Write,
    ) -> laravel::Result<()> {
        Self::record("write")?;
        Self::rows().insert(id.to_owned(), payload);
        Ok(())
    }

    async fn destroy(&self, id: &str) -> laravel::Result<()> {
        Self::record("destroy")?;
        Self::rows().remove(id);
        Ok(())
    }
}

struct ProbeDriver;

impl ServiceProvider for ProbeDriver {
    fn register(&self, app: &mut Registrar) {
        app.sessions()
            .extend("probe", |_app: Container| async { Ok(ProbeStore) });
    }
}

/// Test-only stand-in for the resolver step: `x-test-tenant: <id>` puts that tenant into the
/// request extensions. Without the header there is no tenant.
#[derive(Clone)]
struct FakeResolver;

impl Middleware for FakeResolver {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(id) = request.header("x-test-tenant").map(str::to_owned) {
            request
                .extensions_mut()
                .insert(TenantContext::new(Arc::new(tenant(&id))));
        }
        Ok(next.run(request).await)
    }
}

/// Answers `<user> <connection> <leases on it>`, after signing in when `login` is set.
async fn answer(session: &Session, login: bool) -> String {
    if login {
        session.put("user", "alice");
    }
    let user = session
        .get::<String>("user")
        .unwrap_or_else(|| "guest".to_owned());
    let name = db::manager().default_connection_name();
    let leases = name
        .strip_prefix("tenant:")
        .map_or(0, |id| POOLS.leases(&TenantId::new(id).unwrap()));
    format!("{user} {name} {leases}")
}

/// One `TenantConnection` per app; its clones share `POOLS`.
fn tenancy() -> TenantConnection {
    TenantConnection::new(
        POOLS.clone(),
        ConnectionSettings {
            acquire_timeout: ExactDuration::default(),
            idle_timeout: ExactDuration::default(),
        },
    )
}

fn configure(provider: TenancyServiceProvider, tenancy: TenantConnection) -> Application {
    let central = CentralDomains::parse(["admin.example.com"]).unwrap();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "probe")
        .with_env("TENANCY_PRO_STRICT_MODE", "false")
        .with_providers(move |providers| {
            providers.add(ProbeDriver);
            providers.add(provider);
        })
        .with_services(|app| {
            // This application has no central database to read maintenance from.
            let store = Arc::new(crate::maintenance::MemoryMaintenanceStore::new());
            app.instance(crate::maintenance::MaintenanceCache::with_default_ttl(
                store,
            ));
        })
        .with_routing(move |routing, _| {
            routing.web(move |route| {
                // Route-level tenancy inside the group's: must not lease the pool a second time.
                tenant_only(route, &central, &tenancy, |r| {
                    r.get("/login", |s: Session| async move { answer(&s, true).await });
                    r.get(
                        "/whoami",
                        |s: Session| async move { answer(&s, false).await },
                    );
                });
            });
        })
        .create()
}

fn with_http() -> Application {
    let tenancy = tenancy();
    configure(
        TenancyServiceProvider::new().with_http(FakeResolver, tenancy.clone()),
        tenancy,
    )
}

fn without_http() -> Application {
    configure(TenancyServiceProvider::new(), tenancy())
}

// Holding the std lock across awaits is the point: it keeps the whole test serial.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = with_http)]
async fn the_session_is_read_and_saved_on_the_tenant_connection(app: Application) {
    let _serial = serial();
    CALLS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    let central = db::manager().default_connection_name();
    assert!(!central.starts_with("tenant:"));

    // Sign in on tenant `acme`: the handler runs on `tenant:acme` with one lease (the group's),
    // and the session is saved there.
    let created = app.get("/login").header("x-test-tenant", "acme").await;
    let first = calls();
    assert!(
        first.iter().any(|(op, _)| *op == "write")
            && first
                .iter()
                .all(|(_, connection)| connection == "tenant:acme"),
        "the new session is saved on `tenant:acme`, not `{central}`: {first:?}"
    );
    created.assert_status(200);
    assert_eq!(created.text(), "alice tenant:acme 1");
    // The same cookie again: the session is read and saved on `tenant:acme`.
    let again = app
        .get("/whoami")
        .header("x-test-tenant", "acme")
        .with_cookies_from(&created)
        .await;
    again.assert_status(200);
    assert_eq!(again.text(), "alice tenant:acme 1");

    let seen = calls();
    assert!(seen.iter().any(|(op, _)| *op == "read"), "{seen:?}");
    assert!(seen.iter().any(|(op, _)| *op == "write"), "{seen:?}");
    assert!(
        seen.iter()
            .all(|(_, connection)| connection == "tenant:acme"),
        "every store call on the tenant connection, none on `{central}`: {seen:?}"
    );
    assert_eq!(POOLS.stats().leases, 0, "lease released");

    // No tenant: 404 before `StartSession`, so the store is never called.
    app.get("/whoami")
        .with_cookies_from(&created)
        .await
        .assert_status(404);
    assert_eq!(calls().len(), seen.len(), "no store call without a tenant");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = without_http)]
async fn without_http_tenancy_the_web_group_refuses_before_the_session(app: Application) {
    let _serial = serial();
    CALLS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    for request in [
        app.get("/whoami"),
        app.get("/whoami").header("x-test-tenant", "acme"),
    ] {
        request.await.assert_status(404);
    }
    assert!(calls().is_empty(), "store never called: {:?}", calls());
}
