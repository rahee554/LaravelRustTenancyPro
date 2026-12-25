//! The framework bridge: builds a tenant's disk and wraps it so every path is checked first.
//!
//! Framework APIs used, all from `laravel-rust-http-0.5.0` and `laravel-rust-core-0.5.0`:
//! `StorageManager::new` (`src/storage.rs:57`), `StorageManager::build` (`:132`, no name lookup,
//! so the default disk is never consulted), `Disk` (`src/storage/disk.rs:70`), `LocalDisk::new`
//! (`config/filesystems.rs:142`), `S3Disk::new` and `S3Credentials` (`:257`, `:175`).

use std::fmt;

use laravel::config::filesystems::{DiskConfig, LocalDisk, S3Credentials, S3Disk};
use laravel::storage::{Bytes, Contents, Disk, StorageManager};

use super::path::{StoragePathError, validate_relative_path};
use super::settings::StorageSettings;
use crate::middleware::TenantContext;
use crate::scope::{ScopeError, TenantScope};
use crate::tenant::TenantId;

/// Why a tenant storage call failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum TenantStorageError {
    /// The context's tenant is not active, so it gets no disk.
    Scope(ScopeError),
    /// The path was refused before any I/O.
    Path(StoragePathError),
    /// The disk could not be built from the tenant's settings.
    Build(laravel::Error),
    /// The framework disk reported an error.
    Disk(laravel::Error),
}

impl fmt::Display for TenantStorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scope(e) => write!(f, "{e}"),
            Self::Path(e) => write!(f, "{e}"),
            Self::Build(e) => write!(f, "tenant disk could not be built: {e}"),
            Self::Disk(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for TenantStorageError {}

impl From<StoragePathError> for TenantStorageError {
    fn from(e: StoragePathError) -> Self {
        Self::Path(e)
    }
}

/// One tenant's disk. The inner framework disk is private and there is no accessor, so tenant code
/// cannot pass it to `copy_to_disk` or reach another disk through it. Every method validates its
/// paths with [`validate_relative_path`] before the framework disk is touched.
#[derive(Clone)]
pub struct TenantDisk {
    tenant: TenantId,
    disk: Disk,
}

impl fmt::Debug for TenantDisk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TenantDisk")
            .field("tenant", &self.tenant)
            .finish_non_exhaustive()
    }
}

/// Builds the disk for the tenant in `context`, from the tenant's own `settings`, with
/// `manager.build` so no named or default disk is read.
pub fn tenant_disk(
    manager: &StorageManager,
    context: &TenantContext,
    settings: &StorageSettings,
) -> Result<TenantDisk, TenantStorageError> {
    let scope = TenantScope::of(context).map_err(TenantStorageError::Scope)?;
    let tenant = scope.tenant_id().clone();
    let config: DiskConfig = match settings {
        StorageSettings::Local { .. } => {
            let root = settings.local_root(&scope).ok_or_else(|| {
                TenantStorageError::Build(laravel::Error::msg("tenant local root is unavailable"))
            })?;
            LocalDisk::new(root).into()
        }
        StorageSettings::S3 {
            bucket,
            region,
            endpoint,
            path_style,
            keys,
        } => {
            let mut disk = S3Disk::new(bucket.clone(), region.clone());
            disk.endpoint = endpoint.clone();
            disk.path_style = *path_style;
            disk.credentials = Some(S3Credentials {
                access_key: keys.access_key.expose().to_owned(),
                secret_key: keys.secret_key.expose().to_owned(),
                session_token: keys.session_token.as_ref().map(|t| t.expose().to_owned()),
            });
            disk.into()
        }
    };
    let disk = manager.build(config).map_err(TenantStorageError::Build)?;
    Ok(TenantDisk { tenant, disk })
}

impl TenantDisk {
    /// The tenant this disk belongs to.
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// Reads a file (framework limit: 8 MiB).
    pub async fn get(&self, path: &str) -> Result<Bytes, TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk.get(path).await.map_err(TenantStorageError::Disk)
    }

    /// Writes a file.
    pub async fn put(&self, path: &str, contents: impl Contents) -> Result<(), TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk
            .put(path, contents)
            .await
            .map_err(TenantStorageError::Disk)
    }

    /// Whether a file exists.
    pub async fn exists(&self, path: &str) -> Result<bool, TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk
            .exists(path)
            .await
            .map_err(TenantStorageError::Disk)
    }

    /// A file's size in bytes.
    pub async fn size(&self, path: &str) -> Result<u64, TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk.size(path).await.map_err(TenantStorageError::Disk)
    }

    /// Deletes a file.
    pub async fn delete(&self, path: &str) -> Result<(), TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk
            .delete(path)
            .await
            .map_err(TenantStorageError::Disk)
    }

    /// Copies a file within this tenant's disk.
    pub async fn copy(&self, path: &str, destination: &str) -> Result<(), TenantStorageError> {
        let (path, destination) = (
            validate_relative_path(path)?,
            validate_relative_path(destination)?,
        );
        self.disk
            .copy(path, destination)
            .await
            .map_err(TenantStorageError::Disk)
    }

    /// Moves a file within this tenant's disk.
    pub async fn move_to(&self, path: &str, destination: &str) -> Result<(), TenantStorageError> {
        let (path, destination) = (
            validate_relative_path(path)?,
            validate_relative_path(destination)?,
        );
        self.disk
            .move_to(path, destination)
            .await
            .map_err(TenantStorageError::Disk)
    }

    /// Creates a directory.
    pub async fn make_directory(&self, path: &str) -> Result<(), TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk
            .make_directory(path)
            .await
            .map_err(TenantStorageError::Disk)
    }

    /// Whether a directory exists.
    pub async fn directory_exists(&self, path: &str) -> Result<bool, TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk
            .directory_exists(path)
            .await
            .map_err(TenantStorageError::Disk)
    }

    /// Deletes a directory and its contents.
    pub async fn delete_directory(&self, path: &str) -> Result<(), TenantStorageError> {
        let path = validate_relative_path(path)?;
        self.disk
            .delete_directory(path)
            .await
            .map_err(TenantStorageError::Disk)
    }
}
