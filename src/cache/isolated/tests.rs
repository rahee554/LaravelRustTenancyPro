//! The tenant-aware store. `keys` and `model` prove the rules over every small case; the others
//! make it the default store and call the framework's own functions.

use laravel::Application;
use laravel::config::Config;
use laravel::context::{Context, add_hidden};
use laravel_core::context::Internals as _;

use super::*;
use crate::TenancyServiceProvider;
use crate::queue::TENANT_MARKER;
use crate::tenant::TenantId;

mod boot;
mod framework;
mod http;
mod keys;
mod live;
mod model;
mod queue;
#[cfg(feature = "sqlite")]
mod sqlite;
mod suite;

/// An application whose default cache store is `tenant`, kept in `backend`.
fn builder(
    backend: &str,
    configure: impl FnOnce(&mut Config) + 'static,
) -> laravel::foundation::ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        // The `memory` session driver of a test application is refused in strict mode.
        .with_env("TENANCY_PRO_STRICT_MODE", "false")
        .with_env("CACHE_STORE", "tenant")
        .with_env("CACHE_PREFIX", "app_")
        .with_env(setup::BACKEND, backend)
        .with_config(move |config, _| configure(config))
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
}

fn app(backend: &str) -> Application {
    builder(backend, |_| {}).create()
}

/// Runs `work` as code of `tenant`, or of none, in a context of its own.
async fn at<F: Future>(tenant: Option<&str>, work: F) -> F::Output {
    let context = Context::current().expect("in an application").fresh();
    context
        .scope(async {
            if let Some(id) = tenant {
                add_hidden(TENANT_MARKER, id);
            }
            work.await
        })
        .await
}

/// A store outside the framework's manager.
fn bare() -> IsolatedStore {
    IsolatedStore {
        kind: Kind::Tenant,
        keys: Keys("app_".to_owned()),
        backing: Backing::Memory(Memory::default()),
        worker_keys: false,
    }
}

fn space(id: &str) -> Space {
    Space::Tenant(TenantId::new(id).expect("valid id"))
}
