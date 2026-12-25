//! The fail-closed default connection, with the provider's real boot (security review M1).
//!
//! Each app registers a `central` MySQL connection as the framework default. Registering a
//! connection opens nothing (`laravel-rust-database-0.5.0/src/db.rs:292-311`), so no server is
//! needed: the tests only resolve handles and names.

use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::db;

use super::{NO_TENANT_CONNECTION, scoped_connection};
use crate::provider::TenancyServiceProvider;
use crate::scope::ScopeError;

const CENTRAL: &str = "central";

fn app_with(envs: &[(&'static str, &'static str)], extra: Option<&'static str>) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        // Strict mode refuses the framework's default `cookie` session driver.
        .with_env("SESSION_DRIVER", "database")
        .with_envs(envs.iter().copied())
        .with_config(move |config, _| {
            let central = ConnectionConfig::new("mysql://127.0.0.1:3306/central");
            let connections = &mut config.database.connections;
            for name in std::iter::once(CENTRAL).chain(extra) {
                connections.insert(name.into(), central.clone());
            }
            config.database.default = CENTRAL.into();
        })
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .create()
}

fn strict_app() -> Application {
    app_with(&[], None)
}

fn fallback_app() -> Application {
    app_with(
        &[
            ("TENANCY_PRO_STRICT_MODE", "false"),
            ("TENANCY_PRO_ALLOW_CENTRAL_FALLBACK", "true"),
        ],
        None,
    )
}

/// The name of the connection the current task's queries use, through the typed lookup.
async fn scoped_name() -> laravel::Result<String> {
    let connection = scoped_connection(&db::manager())?;
    Ok(connection.name().to_owned())
}

#[laravel::test(app = strict_app)]
async fn strict_mode_points_the_default_at_the_unregistered_sentinel() {
    let manager = db::manager();
    assert_eq!(manager.default_connection_name(), NO_TENANT_CONNECTION);
    let names = manager.connection_names();
    assert!(!names.iter().any(|name| name == NO_TENANT_CONNECTION));
    // The central connection is still registered by name, and the configuration keeps its name.
    assert!(manager.connection(CENTRAL).is_ok());
    assert_eq!(laravel::config().database.default, CENTRAL);
}

#[laravel::test(app = strict_app)]
async fn a_query_outside_a_tenant_scope_is_refused_not_sent_to_central() {
    // A connection-free query resolves the default connection: an error naming the sentinel.
    match db::default_connection() {
        Ok(connection) => panic!("resolved `{}` outside a tenant scope", connection.name()),
        Err(err) => assert!(err.to_string().contains(NO_TENANT_CONNECTION), "{err}"),
    }
    // The typed form: `ScopeError::Missing`, never the central connection.
    match scoped_name().await {
        Ok(name) => panic!("resolved `{name}` outside a tenant scope"),
        Err(err) => assert_eq!(err.downcast_ref::<ScopeError>(), Some(&ScopeError::Missing)),
    }
    // Inside a scope the override wins, as `TenantConnection`'s `tenant:<id>` does.
    let inside = db::using_connection(CENTRAL, scoped_name()).await;
    assert_eq!(inside.expect("inside a scope it resolves"), CENTRAL);
    // Leaving the scope fails closed again.
    assert_eq!(
        db::manager().default_connection_name(),
        NO_TENANT_CONNECTION
    );
}

#[laravel::test(app = strict_app)]
async fn a_default_moved_off_the_sentinel_after_boot_is_refused() {
    // Later code overwrites the default that `install` set at boot.
    db::manager().set_default_connection(CENTRAL);
    assert_eq!(db::manager().default_connection_name(), CENTRAL);
    // Outside a scope the typed lookup refuses instead of returning the central connection.
    match scoped_name().await {
        Ok(name) => panic!("resolved `{name}` after the default was moved off the sentinel"),
        Err(err) => assert_eq!(err.downcast_ref::<ScopeError>(), Some(&ScopeError::Missing)),
    }
    // The guard is broken, so even a scoped call fails closed.
    let inside = db::using_connection(CENTRAL, scoped_name()).await;
    let err = inside.expect_err("a tampered default refuses inside a scope too");
    assert_eq!(err.downcast_ref::<ScopeError>(), Some(&ScopeError::Missing));
}

#[laravel::test(app = fallback_app)]
async fn the_explicit_central_fallback_keeps_the_central_default() {
    assert_eq!(db::manager().default_connection_name(), CENTRAL);
    assert_eq!(scoped_name().await.expect("fallback allowed"), CENTRAL);
}

#[laravel::test]
async fn central_fallback_is_refused_in_strict_mode() {
    let app = app_with(&[("TENANCY_PRO_ALLOW_CENTRAL_FALLBACK", "true")], None);
    let err = app.boot().await.unwrap_err();
    assert!(
        err.to_string()
            .contains("TENANCY_PRO_ALLOW_CENTRAL_FALLBACK"),
        "got: {err}"
    );
}

#[laravel::test]
async fn a_registered_sentinel_name_is_refused_at_boot() {
    let app = app_with(&[], Some(NO_TENANT_CONNECTION));
    let err = app.boot().await.unwrap_err();
    assert!(err.to_string().contains("is reserved"), "got: {err}");
}
