//! One application, tenants on several engines, over HTTP: each request runs on the engine stored
//! with its tenant, or is refused with the fixed 500.

use std::sync::Arc;

use laravel::Application;
use laravel::testing::MakesHttpRequests;

use super::*;
use crate::middleware::test_support::{
    every_configuration, every_stored, kind_of, serial, tenant_on,
};

/// Stand-in for the resolver: the tenant `mix`, whose record names the engine in `x-test-engine`.
struct Stored;

impl Middleware for Stored {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let stored = request
            .header("x-test-engine")
            .and_then(|name| name.parse::<ConnectionEngine>().ok());
        request
            .extensions_mut()
            .insert(TenantContext::new(Arc::new(tenant_on("mix", stored))));
        Ok(next.run(request).await)
    }
}

/// The connection the handler runs on and the engine it is registered for.
async fn which() -> String {
    let manager = db::manager();
    let name = manager.default_connection_name();
    let kind = manager
        .configuration(&name)
        .ok()
        .and_then(|config| kind_of(&config));
    format!("{name} {}", kind.map_or("none", ConnectionEngine::as_str))
}

fn app(engines: TenantEngines) -> Application {
    let tenancy = TenantConnection::from_config(&TenancyConfig::default())
        .expect("valid limits")
        .with_engine(engines);
    Application::configure()
        .with_routing(move |routing, _| {
            routing.routes(move |route| {
                route
                    .get("/which", which)
                    .middleware(Stored)
                    .middleware(tenancy);
            });
        })
        .create()
}

/// All of it: every set of configured engines, and for each one tenant whose record names each
/// engine in turn. The tenant's pool is idle between the requests, so each answer also shows that
/// the pool of the engine before was replaced.
#[allow(clippy::await_holding_lock)]
#[laravel::test]
async fn every_configuration_serves_each_stored_engine_or_answers_the_fixed_500() {
    let _serial = serial();
    for engines in every_configuration() {
        let kinds = engines.kinds();
        let app = app(engines);
        for stored in every_stored() {
            let mut request = app.get("/which").header("accept", "application/json");
            if let Some(stored) = stored {
                request = request.header("x-test-engine", stored.as_str());
            }
            let response = request.await;
            let served = stored.unwrap_or(kinds[0]);
            if kinds.contains(&served) {
                response.assert_status(200);
                assert_eq!(response.text(), format!("tenant:mix {served}"));
            } else {
                response.assert_status(500);
                let body = response.text();
                assert!(
                    body.contains("tenant database settings are invalid"),
                    "{body}"
                );
                assert!(!body.contains("mix") && !body.contains(served.as_str()));
            }
        }
    }
}
