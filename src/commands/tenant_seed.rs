//! Console command `tenant:seed` (D-006, security review H2).
//!
//! Seeds one module for one tenant, on that tenant's database only:
//!
//! 1. The domain is mapped to a tenant id by the [`TenancyBackend`], and the tenant is loaded by
//!    the application's [`TenantLoader`] (registered with
//!    `Registrar::instance_as::<dyn TenantLoader>`). The loaded tenant must carry the id asked for.
//! 2. A tenant that is not active is refused ([`TenantScope`] is only made for a servable tenant).
//! 3. The module must have a seeder, and must be enabled for the tenant: it is in the backend's
//!    [`pending_seeders`](TenancyBackend::pending_seeders) for the tenant (enabled modules with a
//!    seeder that the ledger does not list), or the ledger already lists it (reported as already
//!    seeded, nothing runs).
//! 4. The tenant's connection is built on the [`TenantEngine`] stored with the tenant, or on the
//!    default one (from the engines in the container; the provider registers the HTTP layer's,
//!    ADR-0009 and ADR-0012) and registered with the
//!    framework's `DatabaseManager` (`add_connection`, `laravel-rust-database-0.5.0/src/db.rs:293`)
//!    under the command's private name `seed:tenant:<id>`, never the pool budget's `tenant:<id>`
//!    (security re-review L3): the budget owns that name, so the command can neither reuse a
//!    registration the budget may replace nor remove one the budget still counts. An existing
//!    `seed:tenant:<id>` (another seeding in this process) is reused only when it is exactly the
//!    connection this engine builds for the tenant ([`TenantEngine::serves`], read back with
//!    `DatabaseManager::configuration`, `db.rs:351`); any other is refused. Each seeder runs inside
//!    `db::using_connection` on it (see [`crate::seeding`]). A registration this command made is
//!    removed afterwards (`remove_connection`, `db.rs:460`), when the last run in this process
//!    that uses it finishes (reference-counted per name).
//!
//! The ledger is read and written on the ledger's own connection, outside the tenant scope.
//! Anything missing (an unknown domain or tenant, a failed lookup, invalid database settings, a
//! missing SQLite file, no registered engine, an engine that is not configured, an unregistered
//! port) fails the command
//! before a seeder runs; nothing falls back to the central database or another engine.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::sync::{Mutex, MutexGuard, PoisonError};

use laravel::config::database::ConnectionConfig;
use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};
use laravel::context::Context;
use laravel::db;

use crate::backend::{BackendError, BackendResult, TenancyBackend};
use crate::commands::TenantModuleStore;
use crate::config::TenancyConfig;
use crate::domain::Domain;
use crate::identity::admission;
use crate::middleware::{ConnectionSettings, TenantEngine, registered_engines};
use crate::modules::TenantModules;
use crate::optional::optional;
use crate::plan::Target;
use crate::pool::PoolLimits;
use crate::queue::TenantLoader;
use crate::scope::TenantScope;
use crate::seeding::{ModuleSeeders, SeedLedger, SeedTarget, seed_modules};
use crate::tenant::{Tenant, TenantId};

/// Fixed refusal when the application registered no engine for its tenants.
const NO_ENGINE: &str = "no tenant database engine is registered";

fn fail(message: impl Display) -> laravel::Error {
    laravel::Error::msg(message.to_string())
}

/// Run the seeders of one module for one tenant, only if the seed ledger does not list it (D-006).
#[derive(clap::Parser)]
#[command(name = "tenant:seed")]
struct TenantSeed {
    /// The host of the tenant to seed. Normalized as in request handling.
    #[arg(long)]
    domain: String,
    /// The module whose seeders to run. It must be enabled for the tenant. Seeds once per tenant.
    #[arg(long)]
    module: String,
}

#[laravel::console::command]
impl TenantSeed {
    async fn handle(
        self,
        backend: Inject<dyn TenancyBackend>,
        loader: Inject<dyn TenantLoader>,
        ledger: Inject<dyn SeedLedger>,
        seeders: Inject<ModuleSeeders>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let engines = registered_engines()
            .await
            .map_err(fail)?
            .ok_or_else(|| fail(NO_ENGINE))?;
        let tenant = load_tenant(&*backend, &*loader, &self.domain).await?;
        crate::moves::guard::refuse_while_moving(&tenant.id)
            .await
            .map_err(fail)?;
        let engine = engines.resolve(&tenant.database).map_err(fail)?;
        let scope = TenantScope::for_tenant(&tenant).map_err(fail)?;
        if !needs_seeding(&*backend, &*ledger, &seeders, &tenant.id, &self.module).await? {
            console.line(format!("Already seeded: {}", self.module));
            return Ok(());
        }
        let target = SeedTarget::on_private_connection(scope, seed_connection_name(&tenant.id));
        engine.ready(&tenant.id, &tenant.database.name).await;
        let config = connection_config(engine, &tenant)?;
        // Held to the end of the command: dropping it (also on unwind) removes what was added.
        let _added = register(target.connection(), config, engine, &tenant)?;
        verified(target.connection(), &tenant).await.map_err(fail)?;
        let report = seed_modules(
            &*ledger,
            &seeders,
            &target,
            std::slice::from_ref(&self.module),
        )
        .await;
        let report = report.map_err(fail)?;
        for module in &report.seeded {
            console.line(format!("Seeded: {module}"));
        }
        for module in &report.skipped {
            console.line(format!("Already seeded: {module}"));
        }
        Ok(())
    }
}

/// The tenant that owns `domain`, as the loader returns it. Fails closed on every miss.
async fn load_tenant(
    backend: &dyn TenancyBackend,
    loader: &dyn TenantLoader,
    domain: &str,
) -> laravel::Result<Tenant> {
    let domain = Domain::parse(domain).map_err(|err| fail(format!("invalid domain: {err}")))?;
    let owner = backend
        .tenant_for_domain(&domain)
        .await
        .map_err(fail)?
        .ok_or_else(|| fail(format!("no tenant owns the domain `{}`", domain.as_str())))?;
    let id = TenantId::new(owner).map_err(fail)?;
    let tenant = loader
        .load(&id)
        .await
        .map_err(fail)?
        .ok_or_else(|| fail(format!("tenant `{id}` is unknown")))?;
    // A loader that returns another tenant than the one asked for is refused, never seeded.
    if tenant.id != id {
        return Err(fail(format!("tenant `{id}` is unknown")));
    }
    Ok(tenant)
}

/// Whether the module's seeders still have to run: `false` when the ledger already lists it.
/// Refuses a module without a seeder, and a module the tenant has not enabled.
async fn needs_seeding(
    backend: &dyn TenancyBackend,
    ledger: &dyn SeedLedger,
    seeders: &ModuleSeeders,
    id: &TenantId,
    module: &str,
) -> laravel::Result<bool> {
    if !seeders.has(module) {
        return Err(fail(format!("module {module:?} has no seeder registered")));
    }
    if ledger
        .seeded(id.as_str())
        .await
        .map_err(fail)?
        .contains(module)
    {
        return Ok(false);
    }
    let enabled = match enabled_in_store(id, module).await? {
        Some(enabled) => enabled,
        None => backend
            .pending_seeders(&Target::Tenant(id.as_str().to_owned()))
            .await
            .map_err(fail)?
            .iter()
            .any(|m| m == module),
    };
    if enabled {
        Ok(true)
    } else {
        Err(fail(format!(
            "module {module:?} is not enabled for tenant `{id}`"
        )))
    }
}

/// Whether the module is on for the tenant, by the module store the console reads too; `None`
/// when the application registers none, and the backend's list then decides.
async fn enabled_in_store(id: &TenantId, module: &str) -> laravel::Result<Option<bool>> {
    // `resolve` panics outside the application.
    if Context::current().is_none() {
        return Ok(None);
    }
    let Some(store) = optional::<dyn TenantModuleStore>().await? else {
        return Ok(None);
    };
    let stored = store
        .stored(id)
        .await
        .map_err(fail)?
        .ok_or_else(|| fail(format!("tenant `{id}` is unknown")))?;
    // With what the stored ones need, as for migrations: a module that came in through a new
    // `needs` has its tables but no row.
    let enabled = TenantModules::from_selection(store.catalog(), stored.iter().map(String::as_str))
        .map_err(|_| fail("the tenant has a module the code does not know"))?;
    Ok(Some(enabled.allows(module)))
}

/// The tenant's connection configuration on `engine`, with the pool size and timeouts of the
/// tenancy configuration (its defaults when the section is not loaded).
fn connection_config(engine: &TenantEngine, tenant: &Tenant) -> laravel::Result<ConnectionConfig> {
    let config = laravel::config()
        .get::<TenancyConfig>()
        .cloned()
        .unwrap_or_default();
    let limits = PoolLimits::from_config(&config).map_err(fail)?;
    engine
        .connection_config(
            &ConnectionSettings::from_config(&config),
            tenant,
            limits.max_connections(),
        )
        .map_err(fail)
}

/// The registered connection is the tenant's, before a seeder uses it.
async fn verified(name: &str, tenant: &Tenant) -> BackendResult<()> {
    let connection = db::connection(name)
        .map_err(|_| BackendError::new("the tenant's connection is not registered"))?;
    admission::private(&connection, tenant).await
}

/// The command's private connection name for `id`, `seed:tenant:<id>`. The id is validated
/// (`[a-z0-9][a-z0-9_-]{0,63}`), so it cannot collide across tenants, and the pool budget never
/// registers or removes a name with this prefix.
pub(super) fn seed_connection_name(id: &TenantId) -> String {
    format!("seed:tenant:{}", id.as_str())
}

/// Fixed refusal for a `seed:tenant:<id>` registration that is not exactly this tenant's
/// connection on this engine. No id, host or path.
pub(super) const FOREIGN_REGISTRATION: &str =
    "the tenant's connection is already registered for another database or engine";

/// How many live [`Added`] guards each private name has in this process. Two `tenant:seed` runs
/// for one tenant can overlap; the registration is removed only when the last guard is dropped.
static HOLDERS: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

fn holders() -> MutexGuard<'static, BTreeMap<String, usize>> {
    // The counts stay valid if a holder panicked: every update is one insert or remove.
    HOLDERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Holds the private registration for one run. Dropping the last holder of a name removes the
/// registration, even if a seeder panics; an earlier holder's drop leaves it for the others.
struct Added(String);

impl Drop for Added {
    fn drop(&mut self) {
        // The registry stays locked while the connection is removed, so a run that registers the
        // same name meanwhile cannot have its new registration removed.
        let mut holders = holders();
        match holders.get_mut(&self.0) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                holders.remove(&self.0);
                db::manager().remove_connection(&self.0);
            }
        }
    }
}

/// A guard for `name`, counted in `holders`. `added` is true when the caller just registered it;
/// otherwise a guard exists only if another run of this command holds the name.
fn hold(holders: &mut BTreeMap<String, usize>, name: &str, added: bool) -> Option<Added> {
    match holders.get_mut(name) {
        Some(count) => *count += 1,
        None if added => {
            holders.insert(name.to_owned(), 1);
        }
        None => return None,
    }
    Some(Added(name.to_owned()))
}

/// Registers `name` (the private `seed:tenant:<id>`) unless it is registered already. An existing
/// registration is reused only when `engine` says it is exactly `tenant`'s connection; otherwise
/// the command fails before any seeder runs. Returns a guard when this call added the name or
/// reuses one another run of this command added and still holds; the registration is removed when
/// the last such guard is dropped. A registration this command did not make (no holder) is reused
/// without a guard and is never removed.
fn register(
    name: &str,
    config: ConnectionConfig,
    engine: &TenantEngine,
    tenant: &Tenant,
) -> laravel::Result<Option<Added>> {
    let manager = db::manager();
    let mut holders = holders();
    if manager.connection_names().iter().any(|n| n == name) {
        let existing = manager
            .configuration(name)
            .map_err(|_| fail(FOREIGN_REGISTRATION))?;
        if !engine.serves(&existing, tenant) {
            return Err(fail(FOREIGN_REGISTRATION));
        }
        return Ok(hold(&mut holders, name, false));
    }
    manager.add_connection(name, config);
    Ok(hold(&mut holders, name, true))
}

/// Adds `tenant:seed` to the framework's command list.
pub(super) fn register_command(app: &mut Registrar) {
    app.commands().add::<TenantSeed>();
}

#[cfg(feature = "admin-console")]
pub(crate) mod by_id;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod tests;
