//! A tenant's storage settings: where its disk lives (decision 5, ADR-0004 section 5 and 7).

use std::fmt;
use std::path::PathBuf;

use crate::scope::TenantScope;
use crate::secret::Secret;
use crate::tenant_folder::{DEFAULT_TENANTS_BASE, TenantFolders};

/// Default parent of the tenant folders, relative to the application base path.
pub const DEFAULT_LOCAL_BASE: &str = DEFAULT_TENANTS_BASE;

/// The tenant's own S3 credentials. Every field is a [`Secret`], so `Debug` never prints a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct S3Keys {
    /// Access key id.
    pub access_key: Secret,
    /// Secret access key.
    pub secret_key: Secret,
    /// Session token for temporary credentials.
    pub session_token: Option<Secret>,
}

/// Why storage settings were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StorageSettingsError {
    /// The bucket name is empty.
    EmptyBucket,
    /// The region is empty.
    EmptyRegion,
    /// An access key or secret key is empty.
    EmptyCredentials,
}

impl fmt::Display for StorageSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyBucket => "tenant S3 bucket is empty",
            Self::EmptyRegion => "tenant S3 region is empty",
            Self::EmptyCredentials => "tenant S3 credentials are empty",
        })
    }
}

impl std::error::Error for StorageSettingsError {}

/// Where one tenant's files live. There is no variant for the default disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StorageSettings {
    /// A local directory `<base>/<tenant id>/files` ([`TenantFolders::files`]). A relative `base`
    /// resolves against the application base path.
    Local {
        /// Parent of the tenant folders.
        base: PathBuf,
    },
    /// One S3 bucket per tenant, with the tenant's own credentials. Credentials are required so a
    /// tenant disk never signs with the process's ambient credentials (ADR-0004 section 7).
    S3 {
        /// The tenant's bucket.
        bucket: String,
        /// Region the requests are signed for.
        region: String,
        /// Endpoint of an S3-compatible service, or `None` for AWS.
        endpoint: Option<String>,
        /// Whether URLs put the bucket in the path.
        path_style: bool,
        /// The tenant's own keys.
        keys: S3Keys,
    },
}

impl StorageSettings {
    /// Local storage under [`DEFAULT_LOCAL_BASE`].
    pub fn local() -> Self {
        Self::Local {
            base: PathBuf::from(DEFAULT_LOCAL_BASE),
        }
    }

    /// S3 storage in the tenant's own bucket. Refuses empty bucket, region or keys.
    pub fn s3(
        bucket: impl Into<String>,
        region: impl Into<String>,
        keys: S3Keys,
    ) -> Result<Self, StorageSettingsError> {
        let (bucket, region) = (bucket.into(), region.into());
        if bucket.is_empty() {
            return Err(StorageSettingsError::EmptyBucket);
        }
        if region.is_empty() {
            return Err(StorageSettingsError::EmptyRegion);
        }
        if keys.access_key.expose().is_empty() || keys.secret_key.expose().is_empty() {
            return Err(StorageSettingsError::EmptyCredentials);
        }
        Ok(Self::S3 {
            bucket,
            region,
            endpoint: None,
            path_style: false,
            keys,
        })
    }

    /// The local root for the scope's tenant, or `None` for S3 settings: the `files` folder of the
    /// tenant's folder. The tenant's SQLite file and backups are beside it, in `database` and
    /// `backups`, so no path on the disk reaches them.
    pub fn local_root(&self, scope: &TenantScope) -> Option<PathBuf> {
        match self {
            Self::Local { base } => Some(TenantFolders::new(base).files(scope.tenant_id())),
            Self::S3 { .. } => None,
        }
    }
}
