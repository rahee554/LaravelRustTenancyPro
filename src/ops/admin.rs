//! The logic behind `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop` and
//! `tenant:migrate-status`, independent of the framework.
//!
//! The application implements [`TenantAdmin`] (it owns the central `tenants` table and decides how
//! a database is provisioned). Every function here validates first and calls the port only after
//! all checks pass, so a refusal never writes.

mod error;

pub use error::AdminError;

use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::domain::Domain;
use crate::ops::{CheckEntry, check};
use crate::plan::Target;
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
/// - **Atomic or compensating create.** [`create`](Self::create) must be all-or-nothing, or must
///   compensate on failure (remove the row it wrote and drop any database it provisioned), so a
///   failed create never leaves a half-created tenant that makes a retry fail with "already exists".
///   If a compensation step itself fails, the returned error text must say so and name what is
///   left behind (for example "the inactive tenant row remains"), never hide it.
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
/// - After a failed `tenant:drop`, rerun the same `tenant:drop <id> --confirm=<id>` command. It is
///   safe to repeat and finishes whatever remains.
/// - After a failed `tenant:create`, an inactive leftover row (and database) can be removed with
///   `tenant:drop <id> --confirm=<id>`; then `tenant:create` can be retried. Until then a create
///   with the same id is refused as a duplicate.
///
/// The console prints this guidance after a failed drop or create.
/// - **No secrets in errors.** Implementations must never put the password or a connection string
///   into a returned [`BackendError`]; errors reach the console and logs.
pub trait TenantAdmin: Send + Sync {
    /// Name of the central database. A tenant database must never equal it.
    fn central_database(&self) -> &str;

    /// Every tenant.
    fn list(&self) -> BoxFuture<'_, Result<Vec<TenantSummary>, BackendError>>;

    /// One tenant, or `None` when unknown. Read-only; used for advisory checks.
    fn find<'a>(
        &'a self,
        id: &'a TenantId,
    ) -> BoxFuture<'a, Result<Option<TenantSummary>, BackendError>>;

    /// Registers the tenant (status `inactive`) and provisions its database.
    ///
    /// Must be all-or-nothing, or compensate on failure so no half-created tenant remains. The
    /// store enforces uniqueness of id, domain and database atomically; the command layer's
    /// duplicate checks are advisory only. A uniqueness violation is an error. The error must not
    /// contain the password or a connection string.
    fn create<'a>(&'a self, tenant: &'a NewTenant) -> BoxFuture<'a, Result<(), BackendError>>;

    /// Drops this tenant's own database, then removes the tenant record, in that order.
    /// `database` is the tenant's validated database, never the central one.
    ///
    /// Must be idempotent: when the database is already gone it must still remove the record and
    /// succeed. It must re-check inside its own transaction that the tenant is not active, and
    /// refuse if it is. A failed step is reported in the error text. The error must not contain a
    /// password or a connection string.
    fn drop_tenant<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<(), BackendError>>;
}

/// Output lines for one tenant. Never contains a credential.
pub fn summary_lines(s: &TenantSummary) -> Vec<String> {
    let domains = if s.domains.is_empty() {
        "none".to_owned()
    } else {
        s.domains.join(", ")
    };
    vec![
        format!("Tenant: {}", s.id),
        format!("Status: {}", status_name(s.status)),
        format!("Domains: {domains}"),
        format!("Database host: {}", s.host),
        format!("Database name: {}", s.database.as_str()),
    ]
}

/// The status as the `tenants.status` column spells it.
pub fn status_name(status: TenantStatus) -> &'static str {
    match status {
        TenantStatus::Active => "active",
        TenantStatus::Inactive => "inactive",
        TenantStatus::Suspended => "suspended",
        TenantStatus::Blocked => "blocked",
    }
}

fn is_central(admin: &dyn TenantAdmin, name: &DatabaseName) -> bool {
    name.as_str().eq_ignore_ascii_case(admin.central_database())
}

/// `tenant:create`: validates every input, refuses duplicates and the central database, then
/// registers the tenant. Returns the validated id.
pub async fn create_tenant(
    admin: &dyn TenantAdmin,
    id: &str,
    domain: &str,
    database: &str,
    host: Option<String>,
    username: Option<String>,
    password: Secret,
) -> Result<TenantId, AdminError> {
    let id = TenantId::new(id)?;
    let domain = Domain::parse(domain).map_err(AdminError::Domain)?;
    let database = DatabaseName::new(database)?;
    if is_central(admin, &database) {
        return Err(AdminError::DatabaseInUse(database.as_str().to_owned()));
    }
    if admin.find(&id).await?.is_some() {
        return Err(AdminError::Exists(id.to_string()));
    }
    for other in admin.list().await? {
        // Stored domains may not be normalized; compare case-insensitively.
        if other
            .domains
            .iter()
            .any(|d| d.trim().eq_ignore_ascii_case(domain.as_str()))
        {
            return Err(AdminError::DomainTaken(domain.into_string()));
        }
        if other
            .database
            .as_str()
            .eq_ignore_ascii_case(database.as_str())
        {
            return Err(AdminError::DatabaseInUse(database.as_str().to_owned()));
        }
    }
    let new = NewTenant {
        id: id.clone(),
        domain,
        database,
        host,
        username,
        password,
    };
    admin.create(&new).await?;
    Ok(id)
}

/// `tenant:list`: every tenant, sorted by id.
pub async fn list_tenants(admin: &dyn TenantAdmin) -> Result<Vec<TenantSummary>, AdminError> {
    let mut all = admin.list().await?;
    all.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(all)
}

/// `tenant:show`: one tenant. An unknown id is an error.
pub async fn show_tenant(admin: &dyn TenantAdmin, id: &str) -> Result<TenantSummary, AdminError> {
    let id = TenantId::new(id)?;
    admin
        .find(&id)
        .await?
        .ok_or_else(|| AdminError::Unknown(id.to_string()))
}

/// `tenant:drop`: drops a tenant's own database. Every refusal happens before the port is called.
///
/// Requires `confirm` to equal the tenant id exactly, an existing tenant that is not active, and a
/// database name that is not the central one.
pub async fn drop_tenant(
    admin: &dyn TenantAdmin,
    id: &str,
    confirm: Option<&str>,
) -> Result<TenantId, AdminError> {
    let id = TenantId::new(id)?;
    if confirm != Some(id.as_str()) {
        return Err(AdminError::ConfirmationRequired(id.to_string()));
    }
    let tenant = admin
        .find(&id)
        .await?
        .ok_or_else(|| AdminError::Unknown(id.to_string()))?;
    if tenant.status.is_servable() {
        return Err(AdminError::Active(id.to_string()));
    }
    if is_central(admin, &tenant.database) {
        return Err(AdminError::DatabaseInUse(
            tenant.database.as_str().to_owned(),
        ));
    }
    admin.drop_tenant(&id, &tenant.database).await?;
    Ok(id)
}

/// `tenant:migrate-status`: read-only, reusing [`check`]. With an id it reports that tenant (an
/// unknown id is an error); without one, every tenant. The central database is not included.
pub async fn migrate_status(
    backend: &dyn TenancyBackend,
    id: Option<&str>,
) -> Result<Vec<CheckEntry>, AdminError> {
    let wanted = id.map(TenantId::new).transpose()?;
    let entries = check(backend, None).await.map_err(AdminError::Ops)?;
    let tenants: Vec<CheckEntry> = entries
        .into_iter()
        .filter(|e| match (&e.target, &wanted) {
            (Target::Central, _) => false,
            (Target::Tenant(t), Some(w)) => t == w.as_str(),
            (Target::Tenant(_), None) => true,
        })
        .collect();
    if let Some(w) = wanted
        && tenants.is_empty()
    {
        return Err(AdminError::Unknown(w.to_string()));
    }
    Ok(tenants)
}
