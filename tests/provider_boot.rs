//! Boots a real `laravel::Application` with the tenancy provider and checks the configuration gate.
//! Requires the `laravel` feature.
#![cfg(feature = "laravel")]

use laravel::Application;
use laravel_rust_tenancy_pro::TenancyServiceProvider;

async fn boot_with(envs: &[(&str, &str)]) -> laravel::Result<()> {
    let app = Application::configure()
        // Strict mode refuses the framework's default `cookie` session driver (ADR-0004 section 5);
        // a test may still override this.
        .with_env("SESSION_DRIVER", "database")
        .with_envs(envs.iter().map(|(k, v)| (*k, *v)))
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .try_create()
        .map_err(|err| laravel::Error::msg(format!("{err:?}")))?;
    app.boot().await
}

#[laravel::test]
async fn default_configuration_boots() {
    boot_with(&[]).await.expect("defaults are valid");
}

#[laravel::test]
async fn central_fallback_is_refused_in_strict_mode() {
    let err = boot_with(&[("TENANCY_PRO_ALLOW_CENTRAL_FALLBACK", "true")])
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("TENANCY_PRO_ALLOW_CENTRAL_FALLBACK"),
        "got: {err}"
    );
}

#[laravel::test]
async fn an_unknown_resolver_is_refused_at_boot() {
    let err = boot_with(&[("TENANCY_PRO_RESOLVER", "magic")])
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("TENANCY_PRO_RESOLVER"),
        "got: {err}"
    );
    boot_with(&[("TENANCY_PRO_RESOLVER", "path")])
        .await
        .expect("a known resolver boots");
}

#[laravel::test]
async fn the_subdomain_resolver_needs_a_base_domain_at_boot() {
    let err = boot_with(&[("TENANCY_PRO_RESOLVER", "subdomain")])
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("TENANCY_PRO_BASE_DOMAINS"),
        "got: {err}"
    );
    boot_with(&[
        ("TENANCY_PRO_RESOLVER", "subdomain"),
        ("TENANCY_PRO_BASE_DOMAINS", "example.test"),
    ])
    .await
    .expect("a base domain boots");
}

#[laravel::test]
async fn total_pool_budget_must_cover_one_pool() {
    let err = boot_with(&[
        ("TENANCY_PRO_POOL_MAX_CONNECTIONS", "10"),
        ("TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS", "5"),
    ])
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("MAX_TOTAL_CONNECTIONS"),
        "got: {err}"
    );
}
