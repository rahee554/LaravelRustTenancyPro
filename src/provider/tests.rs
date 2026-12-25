use laravel::Application;
use laravel::testing::MakesHttpRequests;

use super::*;

/// A resolver step that ignores the setting: it answers every request that reaches it.
#[derive(Clone, Copy, Debug)]
struct Answers;

impl Middleware for Answers {
    async fn handle(&self, _request: Request, _next: Next) -> laravel::Result<Response> {
        Ok(Response::new("resolver"))
    }
}

fn app(enabled: &str) -> Application {
    let tenancy = TenantConnection::from_config(&TenancyConfig::default()).expect("valid limits");
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("SESSION_DRIVER", "database")
        .with_env("TENANCY_PRO_ENABLED", enabled)
        .with_providers(move |providers| {
            providers.add(TenancyServiceProvider::new().with_http(Answers, tenancy));
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/ping", || async { "route" });
            });
            routing.api(|route| {
                route.get("/ping", || async { "route" });
            });
        })
        .create()
}

#[laravel::test]
async fn disabled_tenancy_refuses_before_the_resolver_step() {
    for path in ["/ping", "/api/ping"] {
        let on = app("true").get(path).await;
        on.assert_status(200);
        on.assert_see("resolver");
        app("false").get(path).await.assert_status(404);
    }
}
