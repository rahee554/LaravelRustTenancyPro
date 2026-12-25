//! Why an admin command refused or failed.

use std::fmt;

use super::CreateStep;
use crate::backend::BackendError;
use crate::domain::DomainError;
use crate::ops::OpsError;
use crate::tenant::TenantError;

/// Why an admin command refused or failed.
#[derive(Debug)]
#[non_exhaustive]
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
    /// The domain is one of the application's central domains.
    CentralDomain(String),
    /// A database user without a password, or a password without a user.
    Credentials,
    /// An unfinished tenant is on another server than the one now asked for.
    OtherServer(String),
    /// `tenant:create` failed at `step`. `leftovers` names what rollback could not remove; it is
    /// empty when the rollback was complete.
    CreateFailed {
        /// The step that failed.
        step: CreateStep,
        /// The port's error text, with the password removed.
        cause: String,
        /// What is still there, for example `database tenant_x`.
        leftovers: Vec<String>,
    },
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
            Self::CreateFailed {
                step,
                cause,
                leftovers,
            } if leftovers.is_empty() => {
                write!(
                    f,
                    "tenant:create failed at step `{step}`: {cause}; rolled back, nothing left"
                )
            }
            Self::CreateFailed {
                step,
                cause,
                leftovers,
            } => write!(
                f,
                "tenant:create failed at step `{step}`: {cause}; rollback incomplete, left behind: {}",
                leftovers.join(", ")
            ),
            Self::Active(id) => write!(
                f,
                "refusing: tenant `{id}` is active; suspend, block or deactivate it first"
            ),
            Self::CentralDomain(d) => write!(
                f,
                "refusing: the domain `{d}` is a central domain and cannot belong to a tenant"
            ),
            Self::OtherServer(id) => write!(
                f,
                "refusing: the create of tenant `{id}` was begun on another database server; \
                 leave the server out to continue it there"
            ),
            Self::Credentials => f.write_str(
                "refusing: give a database user and its password together (--username with \
                 --password-file), or neither",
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
