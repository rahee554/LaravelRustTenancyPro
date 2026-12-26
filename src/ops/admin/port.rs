//! The port the admin commands drive: [`TenantAdmin`], and the values it takes and returns.

use crate::backend::{BackendError, BoxFuture};
use crate::domain::Domain;
use crate::pool::ConnectionEngine;
use crate::secret::Secret;
use crate::tenant::{DatabaseName, TenantId, TenantStatus};

/// A tenant to register. The password is a [`Secret`]: redacted in `Debug`, never printed.
#[derive(Debug, Clone)]
pub struct NewTenant {
    /// Validated id.
    pub id: TenantId,
    /// First domain, normalized as in request handling.
    pub domain: Domain,
    /// The tenant's own database name. Never the central database.
    pub database: DatabaseName,
    /// Database host. `None` means the application's default.
    pub host: Option<String>,
    /// Database user. `None` means the application's default.
    pub username: Option<String>,
    /// Database password.
    pub password: Secret,
}

/// How [`TenantAdmin::drop_due_tenant`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueDrop {
    /// This call removed the tenant.
    Dropped,
    /// The tenant was already gone.
    Gone,
    /// Its scheduled deletion was cancelled or moved: nothing was dropped.
    NotDue,
}

/// What `tenant:list` and `tenant:show` may reveal. It has no credential field by design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantSummary {
    /// Tenant id.
    pub id: TenantId,
    /// Lifecycle status.
    pub status: TenantStatus,
    /// Domains that resolve to this tenant.
    pub domains: Vec<String>,
    /// Database host.
    pub host: String,
    /// Database name.
    pub database: DatabaseName,
}

/// One tenant's stored domains.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainSet {
    /// Every domain that resolves to the tenant.
    pub all: Vec<String>,
    /// The one marked primary, if any.
    pub primary: Option<String>,
}

/// What [`TenantAdmin::insert_domain`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainInsert {
    /// The domain is now the tenant's.
    Added,
    /// The tenant already had it; nothing changed.
    AlreadyOwn,
    /// Another tenant has it; nothing changed.
    Taken,
}

/// What the admin commands need from the application. Implemented by the application.
///
/// # Contract for implementations
///
/// The command layer validates first and treats its own checks (duplicate id, domain or database,
/// central database, active status) as **advisory**: they give a fast, clear refusal but cannot
/// prevent races between two operators. The store behind this port is the authority.
///
/// - **Atomic uniqueness.** The store must enforce uniqueness of tenant id, domain and database
///   atomically (unique indexes or an equivalent), and report a violation as an error. A check-then-
///   insert in application code is not enough.
/// - **Create is orchestrated, not delegated.** [`create_tenant`](super::create_tenant) drives the
///   steps in the order fixed by ADR-0008 (`reserve`, `create_database`, `migrate_database`,
///   `finish_create`) and rolls back with `drop_database` and `release` on failure. The port
///   implements each step and nothing more; a step must not hide a second side effect, except
///   that `create_database` records in the reserved row that it made the database, which
///   [`owns_database`](Self::owns_database) reads when a create is resumed.
/// - **Drop order: database first, then record.** [`drop_tenant`](Self::drop_tenant) drops the
///   tenant's database first and removes the tenant record second. A partial failure therefore
///   always leaves "database gone, record present", which a retry can finish because the command
///   layer still finds the record. The reverse order would leave an orphan database that no command
///   can reach. Implementations must not reverse it.
/// - **Idempotent, safe drop.** `drop_tenant` must be idempotent: when the database is already gone
///   (a previous attempt failed between the two steps) it must treat that step as done and still
///   remove the record, succeeding. It must re-check inside its own transaction that the tenant is
///   not active; the command layer's earlier check can be stale by then. A failure of either step
///   must be reported in the error text, saying which step failed.
///
/// # Operator recovery
///
/// - After a failed `tenant:drop`, run `tenant:drop <id> --confirm=<id> --now --no-backup`. It is
///   safe to repeat and finishes whatever remains.
/// - After a failed `tenant:create` the command rolls back what it made. If it reports leftovers,
///   rerun the same `tenant:create` (it resumes a row still marked provisioning) or remove them with
///   `tenant:drop <id> --confirm=<id>`.
///
/// The console prints this guidance after a failed drop or create.
/// - **No secrets in errors.** Implementations must never put the password or a connection string
///   into a returned [`BackendError`]; errors reach the console and logs.
/// - **Migrations of a create.** An application's own admin cannot run them through the package's
///   `ModuleBackend`, which refuses an unfinished tenant; the admin runs them itself.
pub trait TenantAdmin: Send + Sync {
    /// Name of the central database. A tenant database must never equal it.
    fn central_database(&self) -> &str;

    /// Whether this admin drops tenants whose database is on `engine`. A tenant is moved or copied
    /// (`crate::moves`) only to an engine this says yes to; the default is no.
    #[allow(unused_variables)]
    fn serves(&self, engine: ConnectionEngine) -> bool {
        false
    }

    /// Whether `domain` is one of the application's central domains, which `tenant:create`
    /// refuses as a tenant domain. The default knows no central domain.
    #[allow(unused_variables)]
    fn is_central_domain(&self, domain: &Domain) -> bool {
        false
    }

    /// Every tenant.
    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>>;

    /// One tenant, or `None` when unknown. Read-only; used for advisory checks.
    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>>;

    /// Legacy single-call create. Not called by [`create_tenant`](super::create_tenant); kept only
    /// so an older implementation still compiles. Implement the step methods below instead.
    fn create<'a>(&'a self, _tenant: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Create step 1 (ADR-0008): inserts the tenant row with status `inactive` and the
    /// provisioning marker set. The store enforces uniqueness of id, domain and database
    /// atomically; a violation is an error and must leave nothing behind.
    #[allow(unused_variables)]
    fn reserve<'a>(&'a self, tenant: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Whether the row for `id` still carries the provisioning marker (a create that has not
    /// finished). Used to resume an interrupted create.
    #[allow(unused_variables)]
    fn provisioning<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Whether the provisioning row of `id` records that its own earlier `create_database` made
    /// `database`. A resumed create adopts an existing database only when this is `true`; any
    /// other existing database is refused, never migrated or dropped.
    #[allow(unused_variables)]
    fn owns_database<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Whether a database with this name exists on the tenant server.
    #[allow(unused_variables)]
    fn database_exists<'a>(
        &'a self,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Create step 2: creates the tenant's empty database and records in the row that this create
    /// made it (see [`owns_database`](Self::owns_database)). The database counts as made only when
    /// this returns `Ok`: after an error (which may be "it already exists") the caller never drops
    /// it, and keeps the row and reports the database unless [`database_exists`](Self::database_exists)
    /// says it does not exist.
    #[allow(unused_variables)]
    fn create_database<'a>(
        &'a self,
        tenant: &'a NewTenant,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Create step 2 for a pre-created database (`crate::pending`), in place of
    /// [`create_database`](Self::create_database): the database already exists, so this only records
    /// in the reserved row that it is this create's own, as [`owns_database`](Self::owns_database)
    /// reads it. Only needed with a [`PendingPool`](crate::pending::PendingPool).
    #[allow(unused_variables)]
    fn adopt_database<'a>(
        &'a self,
        tenant: &'a NewTenant,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async {
            Err(BackendError::new(
                "this TenantAdmin cannot take a pre-created database",
            ))
        })
    }

    /// Create step 3: runs the tenant migrations on the new database. Must be safe to repeat.
    #[allow(unused_variables)]
    fn migrate_database<'a>(
        &'a self,
        tenant: &'a NewTenant,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Create step 4: clears the provisioning marker. The tenant stays `inactive`.
    #[allow(unused_variables)]
    fn finish_create<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Rollback: drops the database. Must succeed when it is already gone. Called only for a
    /// database the failing create itself made, that is after its `create_database` succeeded.
    #[allow(unused_variables)]
    fn drop_database<'a>(
        &'a self,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// Rollback: removes the tenant row written by `reserve`.
    #[allow(unused_variables)]
    fn release<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async { Err(not_implemented()) })
    }

    /// The stored domains of `id`, or `None` when there is no such tenant. Read by
    /// [`crate::urls`] to build a tenant's URLs and to redirect to its primary domain.
    #[allow(unused_variables)]
    fn tenant_domains<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<DomainSet>, BackendError>> {
        Box::pin(async { Err(no_domain_support()) })
    }

    /// Gives `domain` to the tenant. The store enforces atomically that a domain has one owner
    /// (a unique index), and never takes it from another tenant.
    #[allow(unused_variables)]
    fn insert_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a Domain,
    ) -> BoxFuture<'a, Result<DomainInsert, BackendError>> {
        Box::pin(async { Err(no_domain_support()) })
    }

    /// Removes `domain` from the tenant, only when it is that tenant's. `false` when it was not.
    #[allow(unused_variables)]
    fn delete_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a Domain,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(no_domain_support()) })
    }

    /// Marks `domain` as the tenant's only primary domain, atomically. `false`, changing
    /// nothing, when the domain is not that tenant's.
    #[allow(unused_variables)]
    fn set_primary_domain<'a>(
        &'a self,
        id: &'a TenantId,
        domain: &'a Domain,
    ) -> BoxFuture<'a, Result<bool, BackendError>> {
        Box::pin(async { Err(no_domain_support()) })
    }

    /// Drops this tenant's own database, then removes the tenant record, in that order.
    /// `database` is the tenant's validated database, never the central one.
    ///
    /// Returns `true` when this call removed the record (also when it finishes an earlier half-done
    /// drop), and `false` when the record was already gone, so that of two concurrent drops only one
    /// is reported.
    ///
    /// Must be idempotent: when the database is already gone it must still remove the record and
    /// succeed. It must re-check inside its own transaction that the tenant is not active, and
    /// refuse if it is. A failed step is reported in the error text. The error must not contain a
    /// password or a connection string.
    fn drop_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<bool, BackendError>>;

    /// [`drop_tenant`](Self::drop_tenant), but only while the row of the package's own
    /// `tenant_deletions` table still makes the tenant due at `now`. The row must be read inside
    /// the drop's transaction, after the tenant's record is locked, so a cancel that has returned
    /// always counts. Used by `tenant:purge-due` when the schedule is in that table.
    ///
    /// The default does not read the row: with it a cancel between the purge's last look at the
    /// schedule and the drop is still lost. An implementation whose central database holds that
    /// table should override it.
    #[allow(unused_variables)]
    fn drop_due_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
        now: u64,
    ) -> BoxFuture<'a, Result<DueDrop, BackendError>> {
        Box::pin(async move {
            Ok(if self.drop_tenant(id, database).await? {
                DueDrop::Dropped
            } else {
                DueDrop::Gone
            })
        })
    }
}

fn no_domain_support() -> BackendError {
    BackendError::new("this TenantAdmin does not implement tenant domain management")
}

fn not_implemented() -> BackendError {
    BackendError::new("this TenantAdmin does not implement the ADR-0008 create steps")
}
