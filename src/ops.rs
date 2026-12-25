//! The logic behind `tenant:migrate`, `tenancy:check`, `tenant:backup` and `tenant:restore`,
//! scheduled deletion in [`delete`], a rebuild of one tenant in [`fresh`],
//! independent of the framework. Backup and restore of a tenant on any engine are in
//! [`tenant_backup`], over the MySQL ones in [`backup`] and [`restore`]; the
//! administration commands are in [`admin`].
//!
//! D-007: only pending work runs, one tenant at a time. A dry run and a check never call
//! [`TenancyBackend::apply_migrations`].

use std::fmt;

pub mod admin;
pub mod backup;
#[cfg(feature = "laravel")]
pub(crate) mod bounded;
pub mod delete;
pub mod fresh;
pub mod maintenance;
#[cfg(feature = "laravel")]
pub(crate) mod new_tenant;
pub mod restore;
pub mod tenant_backup;
#[cfg(feature = "laravel")]
pub(crate) mod tenant_start;
#[cfg(feature = "laravel")]
pub mod usage;

use crate::backend::{BackendError, TenancyBackend};
use crate::domain::{Domain, DomainError};
use crate::plan::{MigrationStatus, Target, migration_status};
use crate::tenant::{TenantError, TenantId};

/// Why a command could not run.
#[derive(Debug)]
#[non_exhaustive]
pub enum OpsError {
    /// The `--domain` value is not a valid host.
    Domain(DomainError),
    /// No tenant owns the host. The command stops; it never falls back to the central database.
    UnknownDomain(String),
    /// The text is not a tenant id.
    Tenant(TenantError),
    /// There is no tenant with this id.
    UnknownTenant(String),
    /// The backend failed.
    Backend(BackendError),
}

impl fmt::Display for OpsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Domain(err) => write!(f, "invalid domain: {err}"),
            Self::UnknownDomain(host) => write!(f, "no tenant owns the domain `{host}`"),
            Self::Tenant(err) => write!(f, "{err}"),
            Self::UnknownTenant(id) => write!(f, "no tenant `{id}`"),
            Self::Backend(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for OpsError {}

impl From<BackendError> for OpsError {
    fn from(err: BackendError) -> Self {
        Self::Backend(err)
    }
}

/// What `tenant:migrate` found and did for one tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrateReport {
    /// The migrated tenant.
    pub tenant: String,
    /// Pending migrations before the run.
    pub before: Vec<String>,
    /// Pending migrations after the run. Equal to `before` on a dry run.
    pub after: Vec<String>,
    /// Whether this was a dry run, so nothing was written.
    pub dry_run: bool,
}

impl MigrateReport {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!("Tenant: {}", self.tenant)];
        out.push(format!("Pending before: {}", list(&self.before)));
        if self.dry_run {
            out.push("Dry run: nothing was written.".to_owned());
        } else if self.before.is_empty() {
            out.push("Up to date: nothing to run.".to_owned());
        }
        out.push(format!("Pending after: {}", list(&self.after)));
        out
    }
}

/// One target's state in a `tenancy:check` report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckEntry {
    /// The checked target.
    pub target: Target,
    /// Its migration state.
    pub migrations: MigrationStatus,
    /// Seeders that have not run.
    pub seeders: Vec<String>,
}

impl CheckEntry {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let name = match &self.target {
            Target::Central => "central".to_owned(),
            Target::Tenant(id) => format!("tenant {id}"),
        };
        vec![
            format!(
                "[{name}] pending migrations: {}",
                list(&self.migrations.pending)
            ),
            format!(
                "[{name}] orphaned migrations: {}",
                list(&self.migrations.orphaned)
            ),
            format!("[{name}] pending seeders: {}", list(&self.seeders)),
        ]
    }
}

fn list(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    }
}

pub(crate) async fn pending_of(
    backend: &dyn TenancyBackend,
    target: &Target,
) -> Result<MigrationStatus, OpsError> {
    let expected = backend.expected_migrations(target).await?;
    let recorded = backend.recorded_migrations(target).await?;
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    let recorded: Vec<&str> = recorded.iter().map(String::as_str).collect();
    Ok(migration_status(&expected, &recorded))
}

/// Resolves a host with the request-time normalization ([`Domain::parse`]) to a tenant id.
async fn tenant_of(backend: &dyn TenancyBackend, host: &str) -> Result<String, OpsError> {
    let domain = Domain::parse(host).map_err(OpsError::Domain)?;
    backend
        .tenant_for_domain(&domain)
        .await?
        .ok_or_else(|| OpsError::UnknownDomain(domain.into_string()))
}

/// `tenant:migrate --domain=H [--dry-run]`: migrates only the tenant that owns `host`.
///
/// Runs only pending migrations. An up-to-date tenant, and any dry run, writes nothing.
pub async fn migrate_tenant(
    backend: &dyn TenancyBackend,
    host: &str,
    dry_run: bool,
) -> Result<MigrateReport, OpsError> {
    let tenant = tenant_of(backend, host).await?;
    migrate_by_id(backend, &tenant, dry_run).await
}

/// `tenant:migrate <id> [--dry-run]`: [`migrate_tenant`] for the tenant `id`, which must exist.
///
/// # Errors
///
/// [`OpsError`]; an unknown id writes nothing.
pub async fn migrate_known(
    backend: &dyn TenancyBackend,
    id: &str,
    dry_run: bool,
) -> Result<MigrateReport, OpsError> {
    let id = TenantId::new(id).map_err(OpsError::Tenant)?;
    let known = backend.tenant_ids().await?;
    if !known.iter().any(|known| known == id.as_str()) {
        return Err(OpsError::UnknownTenant(id.to_string()));
    }
    migrate_by_id(backend, id.as_str(), dry_run).await
}

/// Migrates a tenant the backend named.
pub(crate) async fn migrate_by_id(
    backend: &dyn TenancyBackend,
    tenant: &str,
    dry_run: bool,
) -> Result<MigrateReport, OpsError> {
    let tenant = tenant.to_owned();
    let target = Target::Tenant(tenant.clone());
    let before = pending_of(backend, &target).await?.pending;
    let after = if dry_run || before.is_empty() {
        before.clone()
    } else {
        backend.apply_migrations(&target, &before).await?;
        pending_of(backend, &target).await?.pending
    };
    Ok(MigrateReport {
        tenant,
        before,
        after,
        dry_run,
    })
}

/// `tenancy:check [--domain=H]`: pending migrations and seeders. Read only.
///
/// With a domain it reports that tenant. Without one it reports the central database and every
/// tenant.
pub async fn check(
    backend: &dyn TenancyBackend,
    host: Option<&str>,
) -> Result<Vec<CheckEntry>, OpsError> {
    let targets = match host {
        Some(host) => vec![Target::Tenant(tenant_of(backend, host).await?)],
        None => {
            let mut all = vec![Target::Central];
            all.extend(backend.tenant_ids().await?.into_iter().map(Target::Tenant));
            all
        }
    };
    let mut entries = Vec::new();
    for target in targets {
        entries.push(check_target(backend, target).await?);
    }
    Ok(entries)
}

/// The [`CheckEntry`] of one target, for `tenancy:check` and `tenant:doctor`. Read only.
pub(crate) async fn check_target(
    backend: &dyn TenancyBackend,
    target: Target,
) -> Result<CheckEntry, OpsError> {
    let migrations = pending_of(backend, &target).await?;
    let seeders = backend.pending_seeders(&target).await?;
    Ok(CheckEntry {
        target,
        migrations,
        seeders,
    })
}

#[cfg(test)]
mod tests;
