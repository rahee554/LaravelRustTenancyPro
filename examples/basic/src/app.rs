//! Builds the application: a central sqlite database and the tenancy provider.

use std::sync::Arc;

use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel_rust_tenancy_pro::config::TenancyConfig;
use laravel_rust_tenancy_pro::middleware::InitializeTenancy;
use laravel_rust_tenancy_pro::resolver::{self, ResolverKind};
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::{TenancyServiceProvider, TenantConnection};

use crate::registry::Registry;
use crate::routes;

/// The header the resolver reports in `Vary`. Tenants are resolved by host only.
const TENANT_HEADER: &str = "X-Tenant";

/// Where the central sqlite file lives, relative to the working directory.
const CENTRAL_URL: &str = "sqlite://storage/central.sqlite?mode=rwc";

/// The parent of the tenant folders (`<id>/database/<id>.sqlite`), created if missing.
pub fn tenants_dir() -> std::io::Result<std::path::PathBuf> {
    let dir = std::env::current_dir()?.join("storage").join("tenants");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn tenancy_provider(directory: &std::path::Path) -> TenancyServiceProvider {
    let config = TenancyConfig::default();
    let connection = TenantConnection::from_config(&config)
        .expect("default tenancy pool limits are valid")
        .with_sqlite_directory(SqliteDirectory::new(directory).expect("the tenant directory is usable"));
    let resolver = InitializeTenancy::from_config(
        resolver::build(ResolverKind::Domain, TENANT_HEADER),
        Arc::new(Registry),
        Arc::new(Registry),
        TENANT_HEADER,
        &config,
    );
    TenancyServiceProvider::new().with_http(resolver, connection)
}

/// The configured application builder.
pub fn configure(directory: &std::path::Path) -> ApplicationBuilder {
    let provider = tenancy_provider(directory);
    Application::configure()
        .with_envs([
            // Strict mode refuses every session driver but an isolated `database` store.
            ("SESSION_DRIVER", "database"),
            ("DB_CONNECTION", "sqlite"),
            ("DATABASE_URL", CENTRAL_URL),
            ("APP_URL", "http://127.0.0.1:9191"),
        ])
        .with_providers(move |providers| {
            providers.add(provider);
        })
        // Requests arrive for each tenant's own domain, so trust the example's domain suffix.
        .with_middleware(|middleware, _| {
            middleware.trust_hosts(["*.example.test"]);
        })
        .with_routing(|routing, _| {
            routing.api(routes::routes);
        })
}
