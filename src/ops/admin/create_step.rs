//! The steps of `tenant:create`, and who is told of them.

use std::fmt;

use crate::backend::BoxFuture;

/// The step of `tenant:create` that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CreateStep {
    /// Inserting the provisioning row.
    Reserve,
    /// Creating the database.
    CreateDatabase,
    /// Running the tenant migrations.
    Migrate,
    /// Clearing the provisioning marker.
    Finish,
}

impl fmt::Display for CreateStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Reserve => "reserve",
            Self::CreateDatabase => "create-database",
            Self::Migrate => "migrate",
            Self::Finish => "finish",
        })
    }
}

/// Told as each step begins, so a caller can show how far a create is.
pub(crate) trait StepReport: Send + Sync {
    /// `step` begins now.
    fn begins(&self, step: CreateStep) -> BoxFuture<'_, ()>;
}

/// Nobody is told.
impl StepReport for () {
    fn begins(&self, _: CreateStep) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}
