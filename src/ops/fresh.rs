//! `tenant:migrate-fresh`: drop every table of ONE tenant's database and migrate it again.
//!
//! The order is fixed, and nothing is dropped before the last refusal:
//!
//! 1. The request alone ([`check_fresh_request`]): one id, no `--all`, `--confirm=<id>`,
//!    `--force`, `--production` outside `local`, no `--live` with `--no-backup`.
//! 2. The record, as for `tenant:restore`: a known tenant, not the central database, the database
//!    of its connection, not active without `--live`; and no other tenant on the same database.
//! 3. The tenant's lock, the one `tenant:backup` and `tenant:restore` hold.
//! 4. The real database behind the connection ([`FreshDatabase::identify`]) is not the central
//!    one, and there are tenant migrations to put back.
//! 5. A backup, unless `--no-backup`; then the record is read again.
//! 6. Drop, check that the migration list is now empty, migrate, seed with `--seed`.
//!
//! It is not one transaction. Each [`FreshError`] says what is left and how to go on.
//! `tenant:migrate` does not take the tenant's lock, so do not run it for the same tenant meanwhile.

use std::path::PathBuf;
use std::sync::Arc;

use super::admin::{TenantAdmin, TenantSummary};
use super::backup::{OperationLock, tenant_database};
use super::restore::guard;
use super::tenant_backup::{BackupEngine, TenantBackups};
use crate::backend::BackendError;
use crate::plan::Target;
use crate::tenant::{DatabaseName, Tenant, TenantId};

mod database;
mod error;
mod request;
pub use database::{DatabaseIdentity, FreshDatabase};
pub use error::{FreshError, MigrationFailure};
pub use request::{FreshReport, FreshRequest, check_fresh_request};

/// Whether `a` and `b` have their own file although their database has the same name.
fn own_files(engine: &BackupEngine, a: &TenantId, b: &TenantId, database: &DatabaseName) -> bool {
    #[cfg(feature = "sqlite")]
    if let BackupEngine::Sqlite(files) = engine {
        use crate::sqlite::TenantFile;
        let path = |id| TenantFile::for_tenant(files, id, database);
        return matches!((path(a), path(b)), (Ok(a), Ok(b)) if a.path() != b.path());
    }
    let _ = (engine, a, b, database);
    false
}

/// Another tenant whose record names the database that would be emptied.
fn shared_with(
    engine: &BackupEngine,
    all: &[TenantSummary],
    tenant: &TenantId,
    database: &DatabaseName,
) -> Option<TenantId> {
    all.iter()
        .filter(|other| {
            other.id != *tenant
                && other
                    .database
                    .as_str()
                    .eq_ignore_ascii_case(database.as_str())
        })
        .find(|other| !own_files(engine, tenant, &other.id, database))
        .map(|other| other.id.clone())
}

/// What `TenantAdmin::provisioning` answers by default.
const NO_CREATE_STEPS: &str = "this TenantAdmin does not implement the ADR-0008 create steps";

/// `tenant:migrate-fresh`: see the module docs for the order of the guards and the steps.
///
/// Setting `backups.stop` ends it before the drop. A drop that started is followed by the
/// migrations, so a signal does not leave the database empty.
///
/// # Errors
///
/// [`FreshError`]; its text says what is left of the tenant's data.
pub async fn migrate_fresh(
    backups: &TenantBackups<'_>,
    admin: &dyn TenantAdmin,
    database: &dyn FreshDatabase,
    request: &FreshRequest<'_>,
) -> Result<FreshReport, FreshError> {
    let id = check_fresh_request(request)?;
    let (id, db) = tenant_database(backups.backend, backups.connections, id.as_str()).await?;
    #[cfg(feature = "laravel")]
    crate::moves::guard::refuse_while_moving(&id).await?;
    let status = guard::check_target(admin, &id, &db, request.live).await?;
    // The backend refuses to migrate an unfinished tenant, so emptying it would leave it empty.
    match admin.provisioning(&id).await {
        Ok(false) => {}
        Ok(true) => return Err(FreshError::Unfinished(id.to_string())),
        // An admin without the create steps of ADR-0008 has no unfinished tenants.
        Err(error) if error.0 == NO_CREATE_STEPS => {}
        Err(error) => return Err(error.into()),
    }
    let all = admin.list().await?;
    // The engine stored with the tenant, never a guess (ADR-0012).
    let engine = backups.engine.engine_for(&db)?;
    if let Some(other) = shared_with(&engine, &all, &id, &db.name) {
        return Err(FreshError::SharedDatabase {
            database: db.name.as_str().to_owned(),
            other: other.to_string(),
        });
    }
    let domain = all
        .iter()
        .find(|s| s.id == id)
        .and_then(|s| s.domains.first().cloned());

    let dir = backups.location.dir_for(&id)?;
    let lock = Arc::new(OperationLock::acquire(&dir, &id)?);
    let tenant = Tenant {
        id: id.clone(),
        status,
        database: db.clone(),
    };
    let (own, central) = database
        .identify(&tenant)
        .await
        .map_err(FreshError::Unreachable)?;
    if own.is_same(&central) {
        return Err(FreshError::CentralDatabase(db.name.as_str().to_owned()));
    }
    if let DatabaseIdentity::Server { name, .. } = &own
        && !name.eq_ignore_ascii_case(db.name.as_str())
    {
        return Err(FreshError::TargetMismatch {
            record: db.name.as_str().to_owned(),
            connection: name.clone(),
        });
    }
    let target = Target::Tenant(id.as_str().to_owned());
    let expected = backups.backend.expected_migrations(&target).await?;
    if expected.is_empty() {
        return Err(FreshError::NoMigrations(id.to_string()));
    }

    let (mut backup, mut backup_warning) = (None, None);
    if let Some(unix_secs) = request.backup {
        let report = backups
            .save_held(&id, &db, &dir, &lock, unix_secs)
            .await
            .map_err(|err| FreshError::BackupFailed(err.to_string()))?;
        backup = Some(report.file);
        backup_warning = report.warning;
    }
    // The status may have changed while the backup ran.
    guard::check_target(admin, &id, &db, request.live).await?;
    if backups.stop.is_stopped() {
        return Err(FreshError::Cancelled);
    }

    if let Err(cause) = database.drop_all(&tenant).await {
        return Err(FreshError::DropFailed {
            tenant: id.to_string(),
            cause,
            backup,
        });
    }
    let failed = |cause: BackendError, applied: Vec<String>, backup: Option<PathBuf>| {
        let pending = expected
            .iter()
            .filter(|name| !applied.contains(name))
            .cloned()
            .collect();
        FreshError::MigrateFailed(Box::new(MigrationFailure {
            tenant: id.to_string(),
            domain: domain.clone(),
            cause,
            applied,
            pending,
            backup,
        }))
    };
    match backups.backend.recorded_migrations(&target).await {
        Ok(left) if left.is_empty() => {}
        Ok(left) => {
            return Err(FreshError::NotEmptied {
                tenant: id.to_string(),
                recorded: left.len(),
                backup,
            });
        }
        Err(cause) => return Err(failed(cause, Vec::new(), backup)),
    }
    if let Err(cause) = backups.backend.apply_migrations(&target, &expected).await {
        // Best effort: an unreadable list reads as nothing applied.
        let applied = backups
            .backend
            .recorded_migrations(&target)
            .await
            .unwrap_or_default();
        return Err(failed(cause, applied, backup));
    }

    let seeded = if request.seed {
        match database.seed(&tenant).await {
            Ok(modules) => Some(modules),
            Err(cause) => {
                return Err(FreshError::SeedFailed {
                    tenant: id.to_string(),
                    cause,
                    backup,
                });
            }
        }
    } else {
        None
    };
    Ok(FreshReport {
        tenant: id.as_str().to_owned(),
        database: db.name.as_str().to_owned(),
        migrations: expected,
        backup,
        backup_warning,
        seeded,
        live: request.live,
    })
}

#[cfg(test)]
mod tests;
