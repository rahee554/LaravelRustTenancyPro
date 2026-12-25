//! Boot, migrations, stores and requests on a SQLite central database in a temporary folder.

mod boot;
mod claims;
#[cfg(any(feature = "mysql", feature = "postgres"))]
mod danger_live;
#[cfg(feature = "central-console")]
mod demo;
mod http;
mod jobs;
mod module_seeding;
mod modules;
mod names;
mod recreated;
mod sign_in;
mod sqlite_drops;
mod sqlite_tenants;
mod stores;
mod world;
mod world_create;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use laravel::Application;
use laravel::config::database::{ConnectionConfig, SqliteOptions};
use laravel::container::Registrar;
use laravel::db;
use laravel::foundation::ServiceProvider;
use laravel::testing::MakesConsoleRequests;

use super::TenancyAdminProvider;
use crate::{CentralDomains, TenancyServiceProvider};

const CENTRAL: &str = "central";
/// A made-up token of the right form.
const TOKEN: &str = "9f1c0b7a4e2d8c6035a1be74d90f2c8e6b3a517d0c9e4f28a7b6d5c30e1f4a92";

/// One made-up key for every application of a test: without it each gets its own random one and
/// cannot read what the one before it encrypted.
const APP_KEY: &str = "base64:bWFkZS11cC1rZXktZm9yLWNvbnNvbGUtdGVzdHMtMzI=";

/// The provider with the central domains the tests use.
fn admin() -> TenancyAdminProvider {
    let domains = ["admin.test", "admin.example.com", "localhost"];
    TenancyAdminProvider::new()
        .with_central_domains(CentralDomains::parse(domains).expect("valid domains"))
}

/// An application's own catch-all route, to show the console leaves it in place.
struct OwnFallback;

impl ServiceProvider for OwnFallback {
    fn register(&self, app: &mut Registrar) {
        app.routing().routes(|route| {
            route.fallback(|| async { "the application's own fallback" });
        });
    }
}

/// A folder for one test's central database, removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let (process, n) = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(format!("tp_admin_console_{process}_{n}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create the scratch directory");
        Self(path)
    }

    /// An application with both providers and these settings.
    fn app(&self, env: &[(&str, &str)]) -> Application {
        self.app_with(env, admin())
    }

    fn app_with(&self, env: &[(&str, &str)], admin: TenancyAdminProvider) -> Application {
        self.build(env, Some(admin), false)
    }

    /// `admin` of `None` is an application that never heard of the console.
    fn build(
        &self,
        env: &[(&str, &str)],
        admin: Option<TenancyAdminProvider>,
        fallback: bool,
    ) -> Application {
        let file = self.0.join("central.sqlite");
        let mut builder = Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("SESSION_DRIVER", "database")
            .with_env("APP_KEY", APP_KEY)
            // The framework drops forwarded headers from a peer it does not trust.
            .with_middleware(|middleware, _| {
                middleware.trust_proxies(["10.0.0.5"]);
            });
        for (key, value) in env {
            builder = builder.with_env(*key, *value);
        }
        builder
            .with_config(move |config, _| {
                let options = SqliteOptions::new().filename(&file).create_if_missing(true);
                let central = ConnectionConfig::sqlite(options);
                config.database.connections.insert(CENTRAL.into(), central);
                config.database.default = CENTRAL.into();
            })
            .with_providers(move |providers| {
                providers.add(TenancyServiceProvider::new());
                if let Some(admin) = admin {
                    providers.add(admin);
                }
                if fallback {
                    providers.add(OwnFallback);
                }
            })
            .create()
    }

    /// The same application, booted and migrated, with the console off.
    async fn migrated(&self) -> Application {
        let app = self.app(&[]);
        app.boot().await.expect("boots");
        app.command("migrate --database=central")
            .await
            .assert_successful();
        app
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn central() -> db::Connection {
    db::connection(CENTRAL).expect("the central connection is registered by name")
}
