//! Tenant asset serving from the tenant-rooted storage path only.

use std::fs;
use std::io::Read;
use std::path::PathBuf;

use super::SiteResponse;
use crate::scope::TenantScope;
use crate::storage::{StoragePathError, StorageSettings, validate_relative_path};

/// Largest asset served, in bytes.
pub const MAX_ASSET_BYTES: u64 = 8 * 1024 * 1024;

/// Why an asset was not served. Callers map every variant to the same 404.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetError {
    /// The path failed validation (traversal, absolute, control characters).
    Path(StoragePathError),
    /// The storage settings have no local root (S3).
    NotLocal,
    /// The extension is not on the allow list.
    Type,
    /// The file is missing, unreadable, too large, or resolves outside the tenant root.
    Unavailable,
}

impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Path(_) => "asset path refused",
            Self::NotLocal => "tenant storage is not local",
            Self::Type => "asset type not allowed",
            Self::Unavailable => "asset unavailable",
        })
    }
}

impl std::error::Error for AssetError {}

/// The content type for a path whose last segment is `name.ext` with a non-empty name and an
/// extension on the allow list. A file called just `png` or `.png` has no extension.
fn content_type(path: &str) -> Option<&'static str> {
    let file = path.rsplit('/').next()?;
    let (stem, ext) = file.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    let ext = ext.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "css" => "text/css; charset=utf-8",
        "woff2" => "font/woff2",
        _ => return None,
    })
}

/// True when the last segment of `path` has a name and an allowed asset extension.
pub(super) fn has_allowed_extension(path: &str) -> bool {
    content_type(path).is_some()
}

/// Windows device names (`CON`, `NUL`, `COM1`, ...) are refused in any segment, with or without an
/// extension, so a request can never open a device on a Windows host.
fn is_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p)
            .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
    })
}

/// The file path for `rel` inside the scope's tenant root. The path is validated first (including
/// reserved device names), then joined to the root from [`StorageSettings::local_root`]. This is
/// public so callers can compute the location; serving goes through [`serve_asset`], which also
/// checks type, symlinks and size.
pub fn asset_path(
    scope: &TenantScope,
    settings: &StorageSettings,
    rel: &str,
) -> Result<PathBuf, AssetError> {
    let rel = validate_relative_path(rel).map_err(AssetError::Path)?;
    if rel.split('/').any(is_reserved_name) {
        return Err(AssetError::Unavailable);
    }
    let root = settings.local_root(scope).ok_or(AssetError::NotLocal)?;
    Ok(root.join(rel))
}

fn read_asset(
    scope: &TenantScope,
    settings: &StorageSettings,
    rel: &str,
) -> Result<(&'static str, Vec<u8>), AssetError> {
    let ct = content_type(rel).ok_or(AssetError::Type)?;
    let path = asset_path(scope, settings, rel)?;
    let root = settings.local_root(scope).ok_or(AssetError::NotLocal)?;
    // Resolve symlinks, then require the file to stay under the tenant's own root.
    let root = fs::canonicalize(root).map_err(|_| AssetError::Unavailable)?;
    let real = fs::canonicalize(path).map_err(|_| AssetError::Unavailable)?;
    if !real.starts_with(&root) || !real.is_file() {
        return Err(AssetError::Unavailable);
    }
    let file = fs::File::open(real).map_err(|_| AssetError::Unavailable)?;
    let len = file.metadata().map_err(|_| AssetError::Unavailable)?.len();
    if len > MAX_ASSET_BYTES {
        return Err(AssetError::Unavailable);
    }
    let mut body = Vec::new();
    file.take(MAX_ASSET_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| AssetError::Unavailable)?;
    if body.len() as u64 > MAX_ASSET_BYTES {
        return Err(AssetError::Unavailable);
    }
    Ok((ct, body))
}

/// Serves one asset from the scope's tenant root. Every failure is the same 404.
pub fn serve_asset(scope: &TenantScope, settings: &StorageSettings, rel: &str) -> SiteResponse {
    match read_asset(scope, settings, rel) {
        Ok((content_type, body)) => SiteResponse {
            status: 200,
            content_type,
            headers: vec![
                ("X-Content-Type-Options", "nosniff"),
                ("Content-Security-Policy", "default-src 'none'; sandbox"),
            ],
            body,
        },
        Err(_) => SiteResponse::not_found(),
    }
}
