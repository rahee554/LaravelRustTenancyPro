//! Boots a real `laravel::Application` with the tenancy provider and checks the session gate
//! (ADR-0004 section 9, check 3). Requires the `laravel` feature.
#![cfg(feature = "laravel")]

use std::time::Duration;

use laravel::Application;
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::session::{Identity, SessionStore, Write};
use laravel_rust_tenancy_pro::TenancyServiceProvider;

/// Boots with exactly `envs` on top of the process environment. No session driver is preset, so
/// an empty list boots with the framework default (`cookie`).
async fn boot_with(envs: &[(&str, &str)]) -> laravel::Result<()> {
    boot_providers(envs, false).await
}

/// Stands in for a store the application registered under its own name. It is never used,
/// because strict boot must refuse the driver before any request runs.
struct StubStore;

impl SessionStore for StubStore {
    async fn read(&self, _id: &str, _lifetime: Duration) -> laravel::Result<Option<String>> {
        Ok(None)
    }

    async fn write(
        &self,
        _id: &str,
        _payload: String,
        _lifetime: Duration,
        _identity: &Identity,
        _write: Write,
    ) -> laravel::Result<()> {
        Ok(())
    }

    async fn destroy(&self, _id: &str) -> laravel::Result<()> {
        Ok(())
    }
}

/// Registers `acme-custom` so the framework accepts the name and the tenancy check is what
/// refuses it.
struct CustomDriver;

impl ServiceProvider for CustomDriver {
    fn register(&self, app: &mut Registrar) {
        app.sessions()
            .extend("acme-custom", |_app: Container| async { Ok(StubStore) });
    }
}

async fn boot_providers(envs: &[(&str, &str)], with_custom_driver: bool) -> laravel::Result<()> {
    let app = Application::configure()
        .with_envs(envs.iter().map(|(k, v)| (*k, *v)))
        .with_providers(move |providers| {
            if with_custom_driver {
                providers.add(CustomDriver);
            }
            providers.add(TenancyServiceProvider::new());
        })
        .try_create()
        .map_err(|err| laravel::Error::msg(format!("{err:?}")))?;
    app.boot().await
}

#[laravel::test]
async fn strict_mode_refuses_the_default_cookie_driver() {
    let err = boot_with(&[]).await.unwrap_err();
    assert!(
        err.to_string().contains("SESSION_DRIVER=cookie"),
        "got: {err}"
    );
    let err = boot_with(&[("SESSION_DRIVER", "cookie")])
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("SESSION_DRIVER=cookie"),
        "got: {err}"
    );
}

#[laravel::test]
async fn strict_mode_refuses_shared_session_stores() {
    // `redis` is covered by the unit tests: without the framework's `redis` feature, the framework
    // itself refuses that driver before boot.
    for driver in ["file", "memory"] {
        let err = boot_with(&[("SESSION_DRIVER", driver)]).await.unwrap_err();
        assert!(
            err.to_string()
                .contains(&format!("SESSION_DRIVER={driver}")),
            "{driver} got: {err}"
        );
    }
    let err = boot_with(&[
        ("SESSION_DRIVER", "database"),
        ("SESSION_CONNECTION", "central"),
    ])
    .await
    .unwrap_err();
    assert!(err.to_string().contains("SESSION_CONNECTION"), "got: {err}");
}

#[laravel::test]
async fn strict_mode_refuses_session_domain() {
    let err = boot_with(&[
        ("SESSION_DRIVER", "database"),
        ("SESSION_DOMAIN", ".example.test"),
    ])
    .await
    .unwrap_err();
    assert!(err.to_string().contains("SESSION_DOMAIN"), "got: {err}");
    assert!(
        !err.to_string().contains("example"),
        "value not echoed: {err}"
    );
}

#[laravel::test]
async fn database_driver_on_the_tenant_connection_boots() {
    boot_with(&[("SESSION_DRIVER", "database")])
        .await
        .expect("database driver with no fixed connection is accepted");
    // A blank domain is unset for the framework's env reader.
    boot_with(&[("SESSION_DRIVER", "database"), ("SESSION_DOMAIN", "null")])
        .await
        .expect("SESSION_DOMAIN=null is unset");
}

#[laravel::test]
async fn without_strict_mode_session_findings_do_not_stop_the_boot() {
    boot_with(&[
        ("TENANCY_PRO_STRICT_MODE", "false"),
        ("SESSION_DRIVER", "cookie"),
        ("SESSION_DOMAIN", ".example.test"),
    ])
    .await
    .expect("warnings only");
}

#[laravel::test]
async fn strict_mode_refuses_a_custom_session_driver() {
    // The driver is registered, so the framework accepts it and only the tenancy check can refuse
    // it. Strict mode must refuse it, not warn.
    let err = boot_providers(&[("SESSION_DRIVER", "acme-custom")], true)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("SESSION_DRIVER=acme-custom is a custom store"),
        "got: {err}"
    );
}

#[laravel::test]
async fn strict_mode_refuses_a_schema_qualified_session_table() {
    let err = boot_with(&[
        ("SESSION_DRIVER", "database"),
        ("SESSION_TABLE", "central.sessions"),
    ])
    .await
    .unwrap_err();
    assert!(err.to_string().contains("SESSION_TABLE"), "got: {err}");
    assert!(
        !err.to_string().contains("central"),
        "value not echoed: {err}"
    );
}
