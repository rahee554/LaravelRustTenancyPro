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
//! 4. The tenant's connection `tenant:<id>` is registered with the framework's `DatabaseManager`
//!    (`add_connection`, `laravel-rust-database-0.4.0/src/db.rs:293`) unless it already is, and
//!    each seeder runs inside `db::using_connection` on it (see [`crate::seeding`]). A
//!    registration this command made is removed afterwards (`remove_connection`, `db.rs:460`).
//!
//! The ledger is read and written on the ledger's own connection, outside the tenant scope.
//! Anything missing (an unknown domain or tenant, a failed lookup, invalid database settings, an
//! unregistered port) fails the command before a seeder runs; nothing falls back to the central
//! database.

use std::fmt::Display;

use laravel::config::database::ConnectionConfig;
use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};
use laravel::db;

use crate::backend::TenancyBackend;
use crate::config::TenancyConfig;
use crate::domain::Domain;
use crate::middleware::ConnectionSettings;
use crate::plan::Target;
use crate::pool::PoolLimits;
use crate::queue::TenantLoader;
use crate::scope::TenantScope;
use crate::seeding::{ModuleSeeders, SeedLedger, SeedTarget, seed_modules};
use crate::tenant::{Tenant, TenantId};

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
        let tenant = load_tenant(&*backend, &*loader, &self.domain).await?;
        let scope = TenantScope::for_tenant(&tenant).map_err(fail)?;
        if !needs_seeding(&*backend, &*ledger, &seeders, &tenant.id, &self.module).await? {
            console.line(format!("Already seeded: {}", self.module));
            return Ok(());
        }
        let target = SeedTarget::new(scope);
        let added = register(target.connection(), connection_config(&tenant)?);
        let report = seed_modules(
            &*ledger,
            &seeders,
            &target,
            std::slice::from_ref(&self.module),
        )
        .await;
        if added {
            db::manager().remove_connection(target.connection());
        }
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
    let pending = backend
        .pending_seeders(&Target::Tenant(id.as_str().to_owned()))
        .await
        .map_err(fail)?;
    if pending.iter().any(|m| m == module) {
        Ok(true)
    } else {
        Err(fail(format!(
            "module {module:?} is not enabled for tenant `{id}`"
        )))
    }
}

/// The tenant's connection configuration, with the pool size and timeouts of the tenancy
/// configuration (its defaults when the section is not loaded).
fn connection_config(tenant: &Tenant) -> laravel::Result<ConnectionConfig> {
    let config = laravel::config()
        .get::<TenancyConfig>()
        .cloned()
        .unwrap_or_default();
    let limits = PoolLimits::from_config(&config).map_err(fail)?;
    ConnectionSettings::from_config(&config)
        .connection_config(tenant, limits.max_connections())
        .map_err(fail)
}

/// Registers `name` unless it is registered already (a tenant request or job in this process holds
/// it; it is the same tenant's connection). Returns whether this call added it.
fn register(name: &str, config: ConnectionConfig) -> bool {
    let manager = db::manager();
    if manager.connection_names().iter().any(|n| n == name) {
        return false;
    }
    manager.add_connection(name, config);
    true
}

/// Adds `tenant:seed` to the framework's command list.
pub(super) fn register_command(app: &mut Registrar) {
    app.commands().add::<TenantSeed>();
}

#[cfg(test)]
mod tests;
