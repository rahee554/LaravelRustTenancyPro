//! Module seeders and the first-enable hook (D-006, D-007).
//!
//! Seeders are registered per module in a [`ModuleSeeders`] registry. They never run from `migrate`
//! or from a request. They run from an explicit command, or once when a module is first enabled for
//! a tenant. The central seed ledger ([`SeedLedger`]) records which modules were seeded, and
//! [`modules_to_seed`] keeps a second enable from seeding again.
//!
//! A seeder runs for one resolved, active tenant, named by a [`SeedTarget`]: the tenant's
//! [`TenantScope`] and its connection (`tenant:<id>`, or `seed:tenant:<id>` under `tenant:seed`).
//! With the `laravel` feature every seeder runs inside
//! `laravel::db::using_connection(target.connection(), ..)`
//! (`laravel-rust-database-0.5.0/src/db.rs:630`), so the default connection a seeder sees is the
//! tenant's, never the central one. The ledger is read and written outside that scope, on the
//! ledger's own connection. A seeder should still query `db::connection(target.connection())`
//! explicitly: the override is task-local, so a task the seeder spawns sees the application
//! default again.
//!
//! A seeder can still run twice, for example after a crash between running and recording. Every
//! seeder must therefore be idempotent (`first_or_create` or `upsert`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use crate::backend::{BackendError, BackendResult, BoxFuture};
use crate::plan::modules_to_seed;
use crate::pool::tenant_connection_name;
use crate::scope::TenantScope;
use crate::tenant::TenantId;

/// The central seed ledger: which modules already ran their seeders for a tenant.
pub trait SeedLedger: Send + Sync {
    /// Modules whose seeders already ran for `tenant`. Read only.
    fn seeded<'a>(&'a self, tenant: &'a str) -> BoxFuture<'a, BackendResult<BTreeSet<String>>>;

    /// Records that `module`'s seeders ran for `tenant`. Recording twice is harmless.
    fn record<'a>(&'a self, tenant: &'a str, module: &'a str) -> BoxFuture<'a, BackendResult<()>>;

    /// The rows of one tenant, or of all, with their times; `None` when this ledger cannot list
    /// them.
    fn records<'a>(
        &'a self,
        tenant: Option<&'a str>,
    ) -> BoxFuture<'a, BackendResult<Option<Vec<crate::module_rules::SeedRecord>>>> {
        let _ = tenant;
        Box::pin(async { Ok(None) })
    }
}

/// The future a seeder returns.
pub type SeedFuture = BoxFuture<'static, BackendResult<()>>;

/// One module's seeder. It receives the [`SeedTarget`] it runs for and must be idempotent.
pub type SeederFn = Arc<dyn Fn(SeedTarget) -> SeedFuture + Send + Sync>;

/// How a seeder's future is entered: on the target's connection, or (tests, no framework) as is.
type Enter = fn(Arc<str>, SeedFuture) -> SeedFuture;

/// Runs the seeder with `connection` as the default connection of its task.
#[cfg(feature = "laravel")]
fn on_connection(connection: Arc<str>, seeder: SeedFuture) -> SeedFuture {
    Box::pin(laravel::db::using_connection(
        connection.to_string(),
        seeder,
    ))
}

/// Without the framework there is no default connection to switch; the seeder uses the
/// connection name from its target. Also the test entry, which needs no running application.
#[cfg(any(test, not(feature = "laravel")))]
fn as_is(_connection: Arc<str>, seeder: SeedFuture) -> SeedFuture {
    seeder
}

#[cfg(feature = "laravel")]
const ENTER: Enter = on_connection;
#[cfg(not(feature = "laravel"))]
const ENTER: Enter = as_is;

/// Where a module's seeders run: one resolved, active tenant and the name of its connection.
///
/// Made only from a [`TenantScope`], so a seeder cannot be pointed at the central database or at
/// a tenant nobody resolved. The connection is `tenant:<id>` ([`tenant_connection_name`]) for a
/// target made with [`new`](Self::new); it must be registered with the database manager while the
/// seeders run, which inside a tenant request or job it is. `tenant:seed` instead registers a
/// private `seed:tenant:<id>` of its own, outside the pool budget, so it never touches the
/// budget's `tenant:<id>`. A seeder must therefore use [`connection`](Self::connection), never a
/// name it builds. An unregistered name makes the seeder's queries fail; they never fall back to
/// another connection.
#[derive(Clone)]
pub struct SeedTarget {
    scope: Arc<TenantScope>,
    connection: Arc<str>,
    enter: Enter,
}

impl SeedTarget {
    /// The target for the tenant of `scope`, on its connection `tenant:<id>`.
    pub fn new(scope: TenantScope) -> Self {
        Self::with_enter(scope, ENTER)
    }

    /// A target whose seeders run without entering the connection, for tests that run no
    /// application.
    #[cfg(test)]
    pub(crate) fn for_tests(scope: TenantScope) -> Self {
        Self::with_enter(scope, as_is)
    }

    /// The target for the tenant of `scope` on `connection`, a name the caller registers for these
    /// seeders alone (`tenant:seed`'s `seed:tenant:<id>`).
    #[cfg(feature = "laravel")]
    pub(crate) fn on_private_connection(scope: TenantScope, connection: String) -> Self {
        Self {
            scope: Arc::new(scope),
            connection: connection.into(),
            enter: ENTER,
        }
    }

    fn with_enter(scope: TenantScope, enter: Enter) -> Self {
        let connection: Arc<str> = tenant_connection_name(&scope).into();
        Self {
            scope: Arc::new(scope),
            connection,
            enter,
        }
    }

    /// The tenant's scope.
    pub fn scope(&self) -> &TenantScope {
        &self.scope
    }

    /// The tenant.
    pub fn tenant_id(&self) -> &TenantId {
        self.scope.tenant_id()
    }

    /// The connection the seeders run on: `tenant:<id>`, or `tenant:seed`'s private
    /// `seed:tenant:<id>`.
    pub fn connection(&self) -> &str {
        &self.connection
    }
}

impl fmt::Debug for SeedTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeedTarget")
            .field("tenant", self.tenant_id())
            .field("connection", &self.connection)
            .finish_non_exhaustive()
    }
}

/// Seeders keyed by module. A module without an entry has nothing to seed.
#[derive(Default, Clone)]
pub struct ModuleSeeders {
    seeders: BTreeMap<String, SeederFn>,
}

impl ModuleSeeders {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers the seeder of one module. Registering a key twice replaces the earlier entry.
    pub fn register(mut self, module: impl Into<String>, seeder: SeederFn) -> Self {
        self.seeders.insert(module.into(), seeder);
        self
    }

    /// Whether the module has a seeder.
    pub fn has(&self, module: &str) -> bool {
        self.seeders.contains_key(module)
    }

    /// The seeder registered under `name`.
    #[cfg(feature = "laravel")]
    pub(crate) fn get(&self, name: &str) -> Option<&SeederFn> {
        self.seeders.get(name)
    }

    /// Every name with a seeder, sorted.
    #[cfg(feature = "laravel")]
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.seeders.keys().map(String::as_str)
    }

    /// Runs the module's seeder for `target`. The seeder function itself is called inside the
    /// entered connection too, so work it does before returning its future also sees the tenant's
    /// connection.
    async fn run(&self, target: &SeedTarget, module: &str) -> BackendResult<()> {
        let Some(seeder) = self.seeders.get(module).cloned() else {
            return Ok(());
        };
        let for_seeder = target.clone();
        let work: SeedFuture = Box::pin(async move { seeder(for_seeder).await });
        (target.enter)(target.connection.clone(), work).await
    }
}

/// What a seeding call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedReport {
    /// Modules whose seeders ran now, in order.
    pub seeded: Vec<String>,
    /// Requested modules skipped because the ledger already had them.
    pub skipped: Vec<String>,
}

/// Runs the seeders of `modules` that the ledger does not list yet for the target's tenant, then
/// records each one. Each seeder runs on the target's connection (see the module docs).
///
/// The caller decides which modules may be seeded: pass only modules the tenant has enabled
/// (`tenant:seed` checks this; the first-enable hook passes the keys enabling just returned).
///
/// A module is recorded only after its seeder succeeded. If a seeder fails the call returns the
/// error; earlier modules stay recorded and the failed one stays pending.
pub async fn seed_modules(
    ledger: &dyn SeedLedger,
    seeders: &ModuleSeeders,
    target: &SeedTarget,
    modules: &[String],
) -> Result<SeedReport, BackendError> {
    let tenant = target.tenant_id().as_str();
    let done = ledger.seeded(tenant).await?;
    let todo = modules_to_seed(modules, &done);
    for module in &todo {
        seeders.run(target, module).await?;
        ledger.record(tenant, module).await?;
    }
    let skipped = modules
        .iter()
        .filter(|m| !todo.contains(m))
        .cloned()
        .collect();
    Ok(SeedReport {
        seeded: todo,
        skipped,
    })
}

/// The first-enable hook: call it with the keys `TenantModules::enable` (or
/// `ModuleAssignments::enable`) returned as newly enabled, and the target of the tenant they were
/// enabled for.
pub async fn on_modules_enabled(
    ledger: &dyn SeedLedger,
    seeders: &ModuleSeeders,
    target: &SeedTarget,
    newly_enabled: &[String],
) -> Result<SeedReport, BackendError> {
    seed_modules(ledger, seeders, target, newly_enabled).await
}

#[cfg(test)]
mod tests;
