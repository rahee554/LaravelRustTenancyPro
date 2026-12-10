//! Tenant-rooted storage with path traversal prevention (ISO-STORAGE-001).
//!
//! Each tenant gets its own disk, built at run time: a local directory per tenant, or one S3
//! bucket per tenant with the tenant's own credentials. Tenant code uses [`TenantDisk`], which has
//! no way to reach the framework's default disk and refuses unsafe paths before any I/O.

pub mod path;
pub mod settings;

#[cfg(feature = "laravel")]
mod disk;

pub use path::{MAX_PATH_LEN, StoragePathError, validate_relative_path};
pub use settings::{DEFAULT_LOCAL_BASE, S3Keys, StorageSettings, StorageSettingsError};

#[cfg(feature = "laravel")]
pub use disk::{TenantDisk, TenantStorageError, tenant_disk};

#[cfg(test)]
mod tests;
