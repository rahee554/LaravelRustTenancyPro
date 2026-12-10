//! Minimal Laravel Rust application that boots with the af-multitenancy provider.

use std::process::ExitCode;

use af_multitenancy::TenancyServiceProvider;
use laravel::Application;
use laravel::routing::Router;

fn routes(route: &mut Router) {
    route.get("/tenancy/status", async || "af-multitenancy: provider booted");
}

fn main() -> ExitCode {
    // Strict mode (the default) refuses the framework's `cookie` session driver, so the example
    // selects the tenant-scoped `database` driver. See docs/ISOLATION.md.
    Application::configure()
        .with_envs([("SESSION_DRIVER", "database")])
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .with_routing(|routing, _| {
            routing.api(routes);
        })
        .run()
}
