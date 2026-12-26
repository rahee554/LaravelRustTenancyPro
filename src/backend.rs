//! The storage side of the migration commands, as a trait.
//!
//! The commands in [`crate::ops`] decide what is pending and what to run. They reach a database
//! only through [`TenancyBackend`], so the decisions can be tested without one. A real backend
//! reads the central `tenants` and `domains` tables, each database's `migrations` table and the seed
//! ledger. Only [`TenancyBackend::apply_migrations`] writes.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

use crate::domain::Domain;
use crate::identity::{MarkAction, MarkState};
use crate::plan::Target;
use crate::pool::ConnectionEngine;
use crate::tenant::TenantId;

/// A boxed, sendable future, so [`TenancyBackend`] can be used as a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A backend failure. Carries a message only; never put a credential in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendError(pub String);

impl BackendError {
    /// Builds an error from a message.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BackendError {}

/// Result of a backend call.
pub type BackendResult<T> = Result<T, BackendError>;

/// What the migration commands need from the central and tenant databases.
pub trait TenancyBackend: Send + Sync {
    /// Whether this backend migrates tenants whose database is on `engine`. A tenant is moved or
    /// copied (`crate::moves`) only to an engine this says yes to; the default is no.
    #[allow(unused_variables)]
    fn serves(&self, engine: ConnectionEngine) -> bool {
        false
    }

    /// The id of the tenant that owns `domain`, or `None` when no tenant does.
    fn tenant_for_domain<'a>(
        &'a self,
        domain: &'a Domain,
    ) -> BoxFuture<'a, BackendResult<Option<String>>>;

    /// Every tenant id, for commands that cover all tenants.
    fn tenant_ids(&self) -> BoxFuture<'_, BackendResult<Vec<String>>>;

    /// The migration names the code expects for `target`, in run order. For a tenant this is only
    /// the migrations of its enabled modules (D-001).
    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>>;

    /// The migration names recorded on the target's database. Read only.
    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>>;

    /// Modules (or central seeders) whose seeders have not run for `target`. Read only.
    fn pending_seeders<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, BackendResult<Vec<String>>>;

    /// Runs and records exactly these migrations on the target's database. The only write.
    ///
    /// Failure contract: this is not all-or-nothing. A migration name is recorded only after that
    /// migration has succeeded. If one fails, the call returns an error; the names before it stay
    /// applied and recorded, and the failed name and the later ones stay pending. Running the
    /// command again computes the pending list afresh, so it applies only the remainder.
    ///
    /// Concurrency contract: this crate takes no lock, and it computes `pending` before calling,
    /// so two runs against the same target can pass overlapping or stale lists. The names passed
    /// in are a request, not the final set to run. The backend must take a per-target lock (for
    /// example a database advisory lock), re-read the recorded names under that lock, and skip
    /// any name already recorded before running it.
    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        pending: &'a [String],
    ) -> BoxFuture<'a, BackendResult<()>>;

    /// Reads the mark in `tenant`'s database that says whose it is, or writes it when there is none
    /// ([`crate::identity`]), with the login that runs the tenant's migrations. The database is not
    /// checked first: this is how it is found out and repaired. The default handles no marks; a
    /// backend of your own calls `identity::read_mark` and `identity::write_mark` here.
    ///
    /// # Errors
    ///
    /// The tenant is unknown, or its database cannot be asked. Another tenant's mark is an answer
    /// ([`MarkState::Other`]), not an error.
    #[allow(unused_variables)]
    fn database_mark<'a>(
        &'a self,
        tenant: &'a TenantId,
        action: MarkAction,
    ) -> BoxFuture<'a, BackendResult<MarkState>> {
        Box::pin(async { Ok(MarkState::Unsupported) })
    }
}
