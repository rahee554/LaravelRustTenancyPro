//! Why an admin command refused or failed.

use std::fmt;

use crate::backend::BackendError;
use crate::domain::DomainError;
use crate::ops::OpsError;
use crate::tenant::TenantError;

/// Why an admin command refused or failed.
#[derive(Debug)]
pub enum AdminError {
    /// Bad tenant id or database name.
    Tenant(TenantError),
    /// Bad domain.
    Domain(DomainError),
    /// The port failed.
    Backend(BackendError),
    /// Read-only status failed.
    Ops(OpsError),
    /// The tenant id already exists.
    Exists(String),
    /// Another tenant owns this domain.
    DomainTaken(String),
    /// No such tenant.
    Unknown(String),
    /// The database name is the central one or already belongs to a tenant.
    DatabaseInUse(String),
    /// `--confirm` was missing or did not equal the tenant id.
    ConfirmationRequired(String),
    /// The tenant is active and must be suspended first.
    Active(String),
}

impl fmt::Display for AdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tenant(e) => write!(f, "{e}"),
            Self::Domain(e) => write!(f, "invalid domain: {e}"),
            Self::Backend(e) => write!(f, "{e}"),
            Self::Ops(e) => write!(f, "{e}"),
            Self::Exists(id) => write!(f, "tenant `{id}` already exists"),
            Self::DomainTaken(d) => write!(f, "the domain `{d}` already belongs to a tenant"),
            Self::Unknown(id) => write!(f, "no tenant `{id}`"),
            Self::DatabaseInUse(n) => write!(
                f,
                "database `{n}` is the central database or already belongs to a tenant"
            ),
            Self::ConfirmationRequired(id) => {
                write!(f, "refusing: pass --confirm={id} (the exact tenant id)")
            }
            Self::Active(id) => write!(
                f,
                "refusing: tenant `{id}` is active; suspend, block or deactivate it first"
            ),
        }
    }
}

impl std::error::Error for AdminError {}

impl From<BackendError> for AdminError {
    fn from(e: BackendError) -> Self {
        Self::Backend(e)
    }
}

impl From<TenantError> for AdminError {
    fn from(e: TenantError) -> Self {
        Self::Tenant(e)
    }
}
