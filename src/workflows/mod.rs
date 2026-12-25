//! Tenant-aware [workflows](https://github.com/laravel/rust-framework/blob/0.x/docs/workflows.md).
//!
//! The framework keeps every run in one store and knows no tenants: two tenants share one set of
//! wait tokens and unique keys, and `workflow::resume`, `find` and `cancel` reach any run. This
//! module is not a second engine. It wraps the framework's `database` or `memory` store (driver
//! [`DRIVER`]) so that the plain framework functions are bound to the calling tenant:
//!
//! - Tokens and unique keys are stored as `tenant:<id>:<name>`, or `central:<name>`.
//! - In a tenant, `find`, `cancel`, `runs`, `waiting_for` and `retry` see that tenant's runs only.
//!   Central code sees every run.
//! - A run belongs to the tenant whose marker the framework copied into the run's own row when it
//!   was started. Each advance restores it, after a restart too.
//! - A run of a suspended or inactive tenant is not advanced. A run of a tenant that no longer
//!   exists is cancelled. Both need the [`TenantJobRuntime`](crate::queue::TenantJobRuntime).
//!
//! The framework advances a run without the tenant's connection, so run each step's work with
//! [`in_tenant`]. Outside it a query fails closed.
//!
//! Framework facts (laravel-rust-workflow 0.5.0): a start saves the context values, hidden ones
//! included (`src/workflow/start.rs`, `encode_context`); each advance restores them into a fresh
//! context (`src/workflow/advance.rs`, `advance_run`); a store is a public trait registered by
//! driver name (`src/workflow/store.rs`, `drivers.rs`).

mod links;
#[cfg(all(test, feature = "sqlite"))]
mod restart_tests;
mod segment;
mod store;
#[cfg(all(test, feature = "sqlite"))]
mod tests;

use std::future::Future;

use laravel::config::Config;
use laravel::config::workflow::StoreConfig;
use laravel::container::Registrar;

pub use links::{RESUME_PATH, resume_url, routes, webhook_url};

use crate::middleware::TenantContext;
use crate::tenancy::{marked_tenant, within_tenant};

/// The driver name of the tenant-aware store.
pub const DRIVER: &str = "tenancy";

/// The name of the store that [`configure`] adds and makes the default.
const STORE: &str = "tenancy-pro";

/// The framework store that the tenant-aware store keeps its runs in.
#[derive(Debug, Clone)]
struct Wraps(String);

/// Set once [`configure`] ran, so that boot can tell an application from the console's demo.
struct Configured;

/// Makes the default workflow store tenant-aware, when it is a framework `database` or `memory`
/// store. [`TenancyServiceProvider`](crate::TenancyServiceProvider) calls this before the
/// application's own config. Call it again after a config that changes `config.workflow.default`;
/// the application does not boot otherwise.
///
/// A `database` store needs an explicit central connection (`DB_WORKFLOW_CONNECTION`).
pub fn configure(config: &mut Config) {
    config.set(Configured);
    let name = config.workflow.default.clone();
    if let Some(StoreConfig::Database(_) | StoreConfig::Memory) = config.workflow.stores.get(&name)
    {
        config
            .workflow
            .add_store(STORE, StoreConfig::custom(DRIVER).settings(Wraps(name)));
        config.workflow.default = STORE.into();
    }
}

/// Why the application must not boot: its default workflow store is not the tenant-aware one.
pub(crate) fn boot_problem(config: &Config) -> Option<String> {
    config.get::<Configured>()?;
    let name = &config.workflow.default;
    let tenanted = matches!(
        config.workflow.stores.get(name),
        Some(StoreConfig::Custom(store)) if store.driver.eq_ignore_ascii_case(DRIVER)
    );
    (!tenanted).then(|| {
        format!(
            "the workflow store `{name}` is not tenant-aware: use a `database` or `memory` store \
             and call `laravel_rust_tenancy_pro::workflows::configure(config)` after setting it"
        )
    })
}

/// Registers the store driver.
pub(crate) fn register(app: &mut Registrar) {
    app.workflow().extend(DRIVER, store::build);
}

/// Runs `work` in the tenant of the current workflow run, on the tenant's connection. Use it for
/// each step's work, and in a workflow's `failed` method.
///
/// The tenant is loaded again and must be active. The run's input cannot change which tenant this
/// is.
///
/// ```ignore
/// run.step("charge", workflows::in_tenant(|_| charge(self.order_id))).await?;
/// ```
///
/// # Errors
///
/// A central run, a tenant that is unknown or not active, a tenant that cannot be opened
/// (PostgreSQL tenants are refused, see [`within_tenant`]), and `work`'s own error.
pub async fn in_tenant<F, Fut, T>(work: F) -> laravel::Result<T>
where
    F: FnOnce(TenantContext) -> Fut,
    Fut: Future<Output = laravel::Result<T>>,
{
    let id = marked_tenant().map_err(|error| laravel::Error::msg(error.to_string()))?;
    within_tenant(&id, work)
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))?
}
