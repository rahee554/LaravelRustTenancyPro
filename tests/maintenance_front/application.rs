//! The application: resolver steps, the homepage and routes of every kind.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::axum::extract::ConnectInfo;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use laravel::http::{Middleware, Next, Request, Response};
use laravel_rust_tenancy_pro::config::TenancyConfig;
use laravel_rust_tenancy_pro::middleware::InitializeTenancy;
use laravel_rust_tenancy_pro::module_store::TenancyModules;
use laravel_rust_tenancy_pro::resolver::{ResolverKind, build_trusted};
use laravel_rust_tenancy_pro::seeding::ModuleSeeders;
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::storage::StorageSettings;
use laravel_rust_tenancy_pro::{
    CentralDomains, ModuleCatalog, ModuleMigrations, TenancyServiceProvider, TenantConnection,
};

use super::world::{PEER_HEADER, PROXY, Scratch, Services};

/// Records the simulated peer as a real server does, before any other middleware of a provider.
#[derive(Clone, Copy)]
struct Peer;

impl Middleware for Peer {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let peer = request
            .header(PEER_HEADER)
            .and_then(|peer| peer.parse().ok());
        if let Some(peer) = peer {
            request
                .extensions_mut()
                .insert(ConnectInfo::<SocketAddr>(peer));
        }
        Ok(next.run(request).await)
    }
}

impl ServiceProvider for Peer {
    fn register(&self, app: &mut Registrar) {
        app.middleware().append(*self);
    }
}

/// The resolver step of `with_http`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Package(ResolverKind),
    /// `InitializeTenancy` inside middleware of the application's own.
    Wrapped,
}

struct Own(InitializeTenancy);

impl Middleware for Own {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        self.0.handle(request, next).await
    }
}

pub fn application(
    scratch: &Scratch,
    step: Step,
    own_route: bool,
    services: Services,
    hits: &Arc<AtomicU32>,
) -> Application {
    let modules = || {
        TenancyModules::new(
            ModuleCatalog::new([]).expect("core only"),
            ModuleMigrations::new(),
            ModuleSeeders::new(),
        )
        .with_backend()
    };
    let tenants = scratch.0.join("tenants");
    let config = TenancyConfig::default();
    let connection = TenantConnection::from_config(&config)
        .expect("limits")
        .with_sqlite_directory(SqliteDirectory::new(&tenants).expect("a directory"));
    let kind = match step {
        Step::Package(kind) => kind,
        Step::Wrapped => ResolverKind::Domain,
    };
    let trusted: SocketAddr = PROXY.parse().expect("an address");
    let demo = modules();
    let resolver = InitializeTenancy::from_config(
        build_trusted(kind, "X-Tenant", &[trusted.ip()]),
        demo.backend(),
        demo.loader(),
        "X-Tenant",
        &config,
    );
    let provider = match step {
        Step::Package(_) => TenancyServiceProvider::new().with_http(resolver, connection),
        Step::Wrapped => TenancyServiceProvider::new().with_http(Own(resolver), connection),
    };
    let central = CentralDomains::parse(["admin.test"]).expect("a domain");
    let provider = provider.with_homepage(&central, StorageSettings::Local { base: tenants });
    let file = scratch.0.join("central.sqlite");
    let hits = hits.clone();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_config(move |config, _| {
            let options = SqliteOptions::new().filename(&file).create_if_missing(true);
            let central = ConnectionConfig::sqlite(options);
            config
                .database
                .connections
                .insert("central".into(), central);
            config.database.default = "central".into();
        })
        .with_providers(move |providers| {
            providers.add(Peer);
            providers.add(provider);
        })
        .with_services(move |app| {
            modules().register(app);
            services(app);
        })
        .with_routing(move |routing, _| {
            let run = move || {
                let hits = hits.clone();
                async move || {
                    hits.fetch_add(1, Ordering::SeqCst);
                    "a handler"
                }
            };
            let (web, api, plain) = (run.clone(), run.clone(), run);
            routing.web(move |route| {
                route.get("/orders", web());
                route.get("/login", web());
                route.post("/login", web());
                route.get("/{tenant}/orders", web());
            });
            routing.api(move |route| {
                route.get("/orders", api());
                route.put("/orders", api());
            });
            routing.routes(move |route| {
                route.post("/webhooks/pay", plain());
                route.get("/admin", plain());
                if own_route {
                    route.get("/maintenance", plain());
                }
            });
        })
        .create()
}
