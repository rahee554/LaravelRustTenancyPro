//! The mark ([`crate::identity`]) around a backup and a restore.

use super::{BackupEngine, Job, TenantBackups};
use crate::identity::{IdentityError, MarkAction, MarkState, required};
use crate::ops::backup::BackupError;
use crate::tenant::TenantId;

/// What the database is wanted for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    /// To save its data.
    Save,
    /// To replace its data. This is also how a restore that was cut off is finished, and how a
    /// SQLite file that cannot be read is repaired.
    Replace,
}

fn refused(why: &IdentityError) -> BackupError {
    BackupError::Refused(format!("refusing: {why}"))
}

impl TenantBackups<'_> {
    /// Before the database is read or replaced. Another tenant's mark refuses it always, `--force` or
    /// not. No mark, or no answer, refuses it only while the setting is on. A restore that was cut
    /// off refuses a backup, which would hold half of the data and look like a good one.
    pub(super) async fn refuse_other_database(
        &self,
        engine: &BackupEngine,
        job: Job<'_>,
        wanted: Use,
    ) -> Result<(), BackupError> {
        #[cfg(feature = "sqlite")]
        if let BackupEngine::Sqlite(files) = engine {
            // The file may still be aside, after a drop that was cut off.
            super::sqlite::put_back(files, job).await?;
        }
        #[cfg(not(feature = "sqlite"))]
        let _ = engine;
        let found = self.backend.database_mark(job.tenant, MarkAction::Read);
        match found.await {
            Ok(MarkState::Other(_)) => Err(refused(&IdentityError::OtherTenant)),
            Ok(MarkState::Unfinished) if wanted == Use::Save => {
                Err(refused(&IdentityError::Unfinished))
            }
            Ok(MarkState::Missing) if required() => Err(refused(&IdentityError::Missing)),
            Ok(MarkState::NoDatabase) if required() && wanted == Use::Save => {
                Err(refused(&IdentityError::Unavailable))
            }
            Err(error) if required() => Err(BackupError::Backend(error)),
            Ok(_) | Err(_) => Ok(()),
        }
    }

    /// After the data was replaced. The restore has marked the database; this makes sure of it, and
    /// marks one that a put-back brought back from before the mark.
    pub(super) async fn mark_again(&self, tenant: &TenantId) -> Result<(), BackupError> {
        let why = match self.backend.database_mark(tenant, MarkAction::Write).await {
            Ok(MarkState::Own | MarkState::Unsupported) => return Ok(()),
            Ok(MarkState::Other(_)) => "it is marked as another tenant's".to_owned(),
            Ok(_) => "it was not marked".to_owned(),
            // The data is right; without the setting nothing asks for the mark.
            #[allow(unused_variables)]
            Err(error) if !required() => {
                #[cfg(feature = "laravel")]
                tracing::warn!(tenant = tenant.as_str(), %error, "a restored database was not marked");
                return Ok(());
            }
            Err(error) => format!("its mark cannot be read: {error}"),
        };
        Err(BackupError::Refused(format!(
            "the data was restored, but {why}; look at the database, then run `tenant:doctor {tenant}`"
        )))
    }
}
