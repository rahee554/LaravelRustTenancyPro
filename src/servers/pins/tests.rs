//! Tenant connections to a registered server, through the request layer. The servers are not
//! there: the handler sends no query, and the fake probe says which server answered.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Source, SslMode};
use laravel::db;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::middleware::{ConnectionSettings, TenantConnection, TenantContext};
use crate::pool::{PoolBudget, PoolLimits};
use crate::servers::fake::{Fake, record};
use crate::tenant::{DatabaseName, Tenant, TenantId, TenantStatus};

struct Site {
    fake: Arc<Fake>,
    app: Application,
    host: String,
    handled: Arc<AtomicUsize>,
    /// The CA file the tenant's open connection verifies against.
    ca: Arc<Mutex<Option<String>>>,
}

struct Named(Arc<Tenant>);

impl Middleware for Named {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let context = TenantContext::new(self.0.clone());
        request.extensions_mut().insert(context);
        Ok(next.run(request).await)
    }
}

impl Site {
    /// One tenant on a trusted, registered server, whose loader has just read the registry. The
    /// host is the test's own: what this process requires for one is never forgotten.
    fn new(host: &str) -> Self {
        let fake = Arc::new(Fake::default());
        let mut server = record("eu", host);
        server.fingerprint = Some("sha256:a".to_owned());
        fake.push(server.clone());
        fake.see(Some("sha256:a"));
        require(host, &server, &fake.registry()).expect("a valid host");
        let tenant = Arc::new(Tenant {
            id: TenantId::new("pinned").unwrap(),
            status: TenantStatus::Active,
            database: TenantDatabase::new(
                host,
                DatabaseName::new("tenant_pinned").unwrap(),
                "user",
                crate::secret::Secret::new("made-up"),
            ),
        });
        let pools = PoolBudget::new(PoolLimits::new(2, 20, 10).unwrap());
        let settings = ConnectionSettings::from_config(&crate::config::TenancyConfig::default());
        let connection = TenantConnection::new(pools, settings);
        let (handled, ca) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(None)));
        let (count, seen) = (handled.clone(), ca.clone());
        let app = Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_routing(move |routing, _| {
                routing.routes(move |route| {
                    let handler = move || {
                        let (count, seen) = (count.clone(), seen.clone());
                        async move {
                            count.fetch_add(1, Ordering::SeqCst);
                            *seen.lock().unwrap() = verified_against("tenant:pinned");
                            "ok"
                        }
                    };
                    route
                        .get("/", handler)
                        .middleware(Named(tenant))
                        .middleware(connection);
                });
            })
            .create();
        Self {
            fake,
            app,
            host: host.to_owned(),
            handled,
            ca,
        }
    }

    /// The status of one request, and whether its handler ran.
    async fn get(&self) -> (u16, bool) {
        let before = self.handled.load(Ordering::SeqCst);
        let status = self.app.get("/").await.status();
        let ran = self.handled.load(Ordering::SeqCst) > before;
        (status.as_u16(), ran)
    }

    async fn trust(&self, fingerprint: &str) {
        self.fake.see(Some(fingerprint));
        let trusted = self.fake.registry().trust("eu", Some("eu")).await;
        trusted.expect("trusted");
    }
}

/// The CA file of the registered connection `name`, only when it also verifies the host.
fn verified_against(name: &str) -> Option<String> {
    let config = db::manager().configuration(name).ok()?;
    ca_of(&config)
}

fn ca_of(config: &ConnectionConfig) -> Option<String> {
    match &config.source {
        Source::MySql(options) if options.ssl_mode == SslMode::VerifyFull => {
            options.ssl_root_cert.as_ref().map(|ca| format!("{ca:?}"))
        }
        _ => None,
    }
}

const SERVED: (u16, bool) = (200, true);
const REFUSED: (u16, bool) = (500, false);
const BUSY: (u16, bool) = (503, false);

#[laravel::test]
async fn a_pool_that_is_open_stops_with_the_trust_and_returns_with_it() {
    let site = Site::new("db-open.pin.test");
    assert_eq!(site.get().await, SERVED);
    assert_eq!(site.get().await, SERVED);
    let seen = site.ca.lock().unwrap().clone();
    assert!(seen.is_some_and(|options| options.contains("ca.crt")));

    let registry = site.fake.registry();
    assert_eq!(registry.distrust("eu").await, Ok(true));
    assert_eq!(site.get().await, REFUSED);
    assert_eq!(registry.distrust("eu").await, Ok(false));
    assert_eq!(site.get().await, REFUSED);
    site.trust("sha256:a").await;
    assert_eq!(site.get().await, SERVED);
}

#[laravel::test]
async fn a_server_that_was_removed_or_whose_record_was_edited_is_refused() {
    let site = Site::new("db-gone.pin.test");
    assert_eq!(site.get().await, SERVED);
    let stored = site.fake.records.lock().unwrap().clone();
    site.fake.records.lock().unwrap().clear();
    assert_eq!(site.get().await, REFUSED);
    // Another CA file written into the table, without the seal the application would give it.
    let mut edited = stored.clone();
    edited[0].ca_file = "of-the-attacker.crt".to_owned();
    *site.fake.records.lock().unwrap() = edited;
    assert_eq!(site.get().await, REFUSED);
    *site.fake.records.lock().unwrap() = stored;
    assert_eq!(site.get().await, SERVED);
}

/// The open pool belongs to the identity it was checked with. A new identity gets a new pool, and
/// that one is checked too.
#[laravel::test]
async fn a_new_pool_is_used_only_when_the_trusted_server_answers() {
    let site = Site::new("db-new.pin.test");
    site.fake.see(Some("sha256:other"));
    assert_eq!(site.get().await, REFUSED);
    site.fake.see(None);
    assert_eq!(site.get().await, BUSY);
    site.fake.see(Some("sha256:a"));
    assert_eq!(site.get().await, SERVED);

    site.trust("sha256:b").await;
    site.fake.see(Some("sha256:a"));
    assert_eq!(
        site.get().await,
        REFUSED,
        "the open pool was not used again"
    );
    site.fake.see(Some("sha256:b"));
    assert_eq!(site.get().await, SERVED);
}

#[laravel::test]
async fn a_server_nobody_registered_has_no_pin_and_costs_nothing() {
    let database = |host: &str, engine| {
        let name = DatabaseName::new("tenant_x").unwrap();
        let made = TenantDatabase::new(host, name, "u", crate::secret::Secret::new("p"));
        match engine {
            Some(engine) => made.on_engine(engine),
            None => made,
        }
    };
    let site = Site::new("db-other.pin.test:3307");
    let pin = async |host: &str, engine| match current(&database(host, engine)).await {
        Ok(pin) => pin.is_some(),
        Err(error) => panic!("{host}: {error}"),
    };
    assert!(pin("DB-OTHER.pin.test:3307", None).await);
    assert!(pin(&site.host, Some(ConnectionEngine::MariaDb)).await);
    assert!(!pin("db-other.pin.test", None).await, "another port");
    assert!(!pin("nobody.pin.test", None).await);
    assert!(!pin(&site.host, Some(ConnectionEngine::Sqlite)).await);
    assert!(!pin(&site.host, Some(ConnectionEngine::Postgres)).await);
}
