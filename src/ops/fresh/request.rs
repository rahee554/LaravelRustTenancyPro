//! The request, the guards that need nothing but the request, and the report.

use std::path::PathBuf;

use super::FreshError;
use crate::tenant::TenantId;

/// What `tenant:migrate-fresh` was asked to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FreshRequest<'a> {
    /// The tenant id.
    pub id: Option<&'a str>,
    /// `--all`: always refused.
    pub all: bool,
    /// `--confirm`: must equal the id exactly.
    pub confirm: Option<&'a str>,
    /// `--force`: required.
    pub force: bool,
    /// `--production`: required unless [`local`](Self::local).
    pub production: bool,
    /// Whether the application's environment is `local`.
    pub local: bool,
    /// `--live`: allow an active tenant. Needs a backup.
    pub live: bool,
    /// The time in the backup's file name, in unix seconds; `None` is `--no-backup`.
    pub backup: Option<u64>,
    /// `--seed`.
    pub seed: bool,
}

/// What `tenant:migrate-fresh` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshReport {
    /// The tenant.
    pub tenant: String,
    /// Its database.
    pub database: String,
    /// The migrations that ran.
    pub migrations: Vec<String>,
    /// The backup written before the drop; `None` with `--no-backup`.
    pub backup: Option<PathBuf>,
    /// A warning of that backup.
    pub backup_warning: Option<String>,
    /// The seeded modules; `None` without `--seed`.
    pub seeded: Option<Vec<String>>,
    /// Whether `--live` was given.
    pub live: bool,
}

impl FreshReport {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!(
            "Rebuilt tenant {} (database {}): all tables dropped, {} migration(s) ran.",
            self.tenant,
            self.database,
            self.migrations.len()
        )];
        match &self.backup {
            Some(file) => out.push(format!("Backup taken before the drop: {}", file.display())),
            None => out.push("Warning: --no-backup: no backup was taken.".to_owned()),
        }
        if let Some(warning) = &self.backup_warning {
            out.push(format!("Warning: {warning}"));
        }
        match &self.seeded {
            Some(modules) if modules.is_empty() => {
                out.push("Seeded: nothing, no enabled module has a seeder.".to_owned());
            }
            Some(modules) => out.push(format!("Seeded: {}", modules.join(", "))),
            None => out.push(
                "Not seeded. The seed ledger is unchanged, so tenant:seed will not run a module \
                 it already lists; use --seed for that."
                    .to_owned(),
            ),
        }
        if self.live {
            out.push(
                "Warning: --live: running servers may hold cached data until \
                 TENANCY_PRO_CACHE_TTL passes."
                    .to_owned(),
            );
        }
        out
    }
}

/// Every refusal that needs only the request. Nothing is read.
///
/// # Errors
///
/// [`FreshError`], for the first of the guards that is not met.
pub fn check_fresh_request(request: &FreshRequest<'_>) -> Result<TenantId, FreshError> {
    if request.all {
        return Err(FreshError::AllRefused);
    }
    let id = request.id.ok_or(FreshError::MissingId)?;
    let id = TenantId::new(id).map_err(|_| FreshError::InvalidTenantId)?;
    if request.confirm != Some(id.as_str()) {
        return Err(FreshError::ConfirmationRequired(id.to_string()));
    }
    if !request.force {
        return Err(FreshError::ForceRequired);
    }
    if !request.local && !request.production {
        return Err(FreshError::ProductionRequired);
    }
    if request.live && request.backup.is_none() {
        return Err(FreshError::LiveNeedsBackup);
    }
    Ok(id)
}
