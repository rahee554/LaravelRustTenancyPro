//! The hook that ends a purge once a signal asked for it.

use super::BeforeDrop;
use crate::backend::{BackendError, BoxFuture};
use crate::ops::backup::{BackupError, StopFlag};
use crate::tenant::{DatabaseName, TenantId};

/// Runs `inner`, and refuses once `stop` is set, both before and after it.
///
/// A trapped signal no longer ends the process, so without this check `purge_due` would go on and
/// drop the remaining tenants after Ctrl-C, at once when no backup is taken ([`super::NoBackup`]).
/// A drop that has started is finished, never cut off half way.
pub struct StopBeforeDrop<'h> {
    /// The hook to run.
    pub inner: &'h dyn BeforeDrop,
    /// Set by the signal trap.
    pub stop: StopFlag,
}

impl StopBeforeDrop<'_> {
    fn check(&self) -> Result<(), BackendError> {
        if self.stop.is_stopped() {
            return Err(BackendError::new(BackupError::Cancelled.to_string()));
        }
        Ok(())
    }
}

impl BeforeDrop for StopBeforeDrop<'_> {
    fn before_drop<'a>(
        &'a self,
        id: &'a TenantId,
        database: &'a DatabaseName,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async move {
            self.check()?;
            let note = self.inner.before_drop(id, database).await?;
            self.check()?;
            Ok(note)
        })
    }

    fn dropped<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Option<String>> {
        self.inner.dropped(id)
    }

    fn after_drop(&self, id: &TenantId) {
        self.inner.after_drop(id);
    }
}
