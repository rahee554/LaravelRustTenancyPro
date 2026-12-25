//! Per-tenant homepage and brand (SITE-001).
//!
//! Each tenant's homepage is rendered only from that tenant's own [`SiteProfile`] and its assets are
//! read only from the tenant-rooted storage path. Every tenant-owned function takes a
//! [`TenantScope`]. A missing context, an inactive tenant, a tenant without a profile, an unknown
//! path and an unavailable asset all produce [`SiteResponse::not_found`], which is built from the
//! crate's one canonical not-found response (`crate::middleware::NOT_FOUND_*`). End to end, an
//! unknown host and a suspended tenant refused by the middleware get the same bytes
//! (`tests/site_http.rs` compares the full responses).
//!
//! With the `laravel` feature, `site_routes` registers `GET /` and `GET /site/assets/{*path}`.
//!
//! # Known gaps (follow-ups)
//!
//! - The production [`FileSiteSource`] reads `site/profile.txt` under the tenant's storage root
//!   (dependency-free line format, see `file_source`). A database-backed source would need an
//!   async trait and a tenant migration, which is not done here.
//! - Registered in the `web` group, the site routes would get a session cookie from
//!   `StartSession` on a resolved tenant's 404 but not on an unknown host's, which breaks
//!   uniformity; `site_routes` is therefore meant for `Routing::routes` (see its docs).
//! - Tenants on S3 storage have no local root, so their assets get a 404.
//! - The symlink-escape test is unix-only.

mod assets;
#[cfg(feature = "laravel")]
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
mod central;
#[cfg(feature = "laravel")]
mod claimed;
#[cfg(feature = "laravel")]
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
mod draft;
mod file_source;
#[cfg(feature = "laravel")]
mod front;
mod render;
#[cfg(feature = "laravel")]
mod routes;

pub use assets::{AssetError, MAX_ASSET_BYTES, asset_path, serve_asset};
#[cfg(feature = "laravel")]
pub use central::CentralSiteSource;
#[cfg(feature = "admin-console")]
pub(crate) use central::{Record, Saved};
#[cfg(feature = "admin-console")]
pub(crate) use claimed::app_claims;
#[cfg(feature = "laravel")]
pub(crate) use claimed::app_has_route;
#[cfg(feature = "laravel")]
pub(crate) use draft::Draft;
#[cfg(feature = "admin-console")]
pub(crate) use draft::{SectionText, Slot};
pub use file_source::{FileSiteSource, MAX_PROFILE_BYTES, PROFILE_FILE};
#[cfg(feature = "laravel")]
pub(crate) use front::{HomepageFront, HomepageMounted, owner};
#[cfg(feature = "admin-console")]
pub(crate) use render::document as preview_document;
#[cfg(feature = "laravel")]
pub(crate) use render::esc;
pub(crate) use render::homepage_response;
pub use render::render_homepage;
#[cfg(feature = "laravel")]
pub use routes::{ASSET_ROUTE, HOMEPAGE_ROUTE, SiteRoutes, site_routes};

/// Longest site title or section heading, in characters.
pub const MAX_TITLE_CHARS: usize = 120;
/// Largest number of sections on one homepage.
pub const MAX_SECTIONS: usize = 20;
/// Longest section body, in characters.
pub const MAX_BODY_CHARS: usize = 4000;

use std::collections::HashMap;

use crate::middleware::{
    NOT_FOUND_BODY, NOT_FOUND_CONTENT_TYPE, NOT_FOUND_HEADERS, NOT_FOUND_STATUS, TenantContext,
};
use crate::scope::TenantScope;
use crate::storage::{StoragePathError, validate_relative_path};
use crate::tenant::TenantId;

/// URL prefix under which a tenant's assets are served.
pub const ASSET_PREFIX: &str = "/site/assets/";

/// Why a [`SiteProfile`] value was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SiteError {
    /// A colour is not `#rgb` or `#rrggbb`.
    BadColour,
    /// The logo path is not a safe relative path.
    BadLogo(StoragePathError),
    /// The title is empty.
    EmptyTitle,
    /// A title, heading or body is longer than its limit.
    TooLong,
    /// The profile already has [`MAX_SECTIONS`] sections.
    TooManySections,
    /// The logo's extension is not an allowed asset type.
    BadLogoType,
}

impl std::fmt::Display for SiteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadColour => f.write_str("colour must be #rgb or #rrggbb"),
            Self::BadLogo(e) => write!(f, "logo path refused: {e}"),
            Self::EmptyTitle => f.write_str("site title is empty"),
            Self::TooLong => f.write_str("site text is too long"),
            Self::TooManySections => f.write_str("too many sections"),
            Self::BadLogoType => f.write_str("logo type not allowed"),
        }
    }
}

impl std::error::Error for SiteError {}

/// A validated CSS colour, `#rgb` or `#rrggbb`. Nothing else can reach a style attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colour(String);

impl Colour {
    /// Accepts only a hash followed by 3 or 6 hex digits.
    pub fn new(value: &str) -> Result<Self, SiteError> {
        let hex = value.strip_prefix('#').ok_or(SiteError::BadColour)?;
        if (hex.len() == 3 || hex.len() == 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(value.to_ascii_lowercase()))
        } else {
            Err(SiteError::BadColour)
        }
    }

    /// The validated colour text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One homepage section. Both fields are plain text and are HTML-escaped when rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Section heading.
    pub heading: String,
    /// Section body text.
    pub body: String,
}

/// A tenant's own homepage data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteProfile {
    title: String,
    logo: Option<String>,
    /// Accent colour.
    pub primary: Colour,
    /// Page background colour.
    pub background: Colour,
    /// Sections in display order.
    pub sections: Vec<Section>,
}

impl SiteProfile {
    /// A profile with a title and colours. The title must not be empty.
    pub fn new(title: &str, primary: &str, background: &str) -> Result<Self, SiteError> {
        if title.trim().is_empty() {
            return Err(SiteError::EmptyTitle);
        }
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(SiteError::TooLong);
        }
        Ok(Self {
            title: title.to_owned(),
            logo: None,
            primary: Colour::new(primary)?,
            background: Colour::new(background)?,
            sections: Vec::new(),
        })
    }

    /// Sets the logo, a path relative to the tenant's storage root.
    pub fn with_logo(mut self, path: &str) -> Result<Self, SiteError> {
        validate_relative_path(path).map_err(SiteError::BadLogo)?;
        if !assets::has_allowed_extension(path) {
            return Err(SiteError::BadLogoType);
        }
        self.logo = Some(path.to_owned());
        Ok(self)
    }

    /// Adds a section. The heading and body are length-limited and the section count is capped.
    pub fn with_section(mut self, heading: &str, body: &str) -> Result<Self, SiteError> {
        if self.sections.len() >= MAX_SECTIONS {
            return Err(SiteError::TooManySections);
        }
        if heading.chars().count() > MAX_TITLE_CHARS || body.chars().count() > MAX_BODY_CHARS {
            return Err(SiteError::TooLong);
        }
        self.sections.push(Section {
            heading: heading.to_owned(),
            body: body.to_owned(),
        });
        Ok(self)
    }

    /// The site title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The logo path relative to the tenant root, if any.
    pub fn logo(&self) -> Option<&str> {
        self.logo.as_deref()
    }
}

/// Where a tenant's profile comes from. Implementations read the tenant's own data using the id in
/// the scope and must never return another tenant's profile.
pub trait SiteSource {
    /// The scope's tenant's profile, or `None` when it has not set one.
    fn profile(&self, scope: &TenantScope) -> Option<SiteProfile>;
}

/// An in-memory [`SiteSource`], keyed by tenant id.
#[derive(Debug, Default)]
pub struct MemorySiteSource {
    profiles: HashMap<TenantId, SiteProfile>,
}

impl MemorySiteSource {
    /// An empty source.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores a tenant's profile.
    pub fn insert(&mut self, id: TenantId, profile: SiteProfile) {
        self.profiles.insert(id, profile);
    }
}

impl SiteSource for MemorySiteSource {
    fn profile(&self, scope: &TenantScope) -> Option<SiteProfile> {
        self.profiles.get(scope.tenant_id()).cloned()
    }
}

/// A response the framework layer turns into an HTTP response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteResponse {
    /// HTTP status.
    pub status: u16,
    /// `Content-Type` value.
    pub content_type: &'static str,
    /// Extra headers.
    pub headers: Vec<(&'static str, &'static str)>,
    /// Body bytes.
    pub body: Vec<u8>,
}

impl SiteResponse {
    /// The one 404 for a missing context, inactive tenant, missing profile and missing asset: the
    /// crate's canonical not-found response (`crate::middleware::NOT_FOUND_*`). Sent through the
    /// framework it becomes exactly `crate::middleware::not_found()`.
    pub fn not_found() -> Self {
        Self {
            status: NOT_FOUND_STATUS,
            content_type: NOT_FOUND_CONTENT_TYPE,
            headers: NOT_FOUND_HEADERS.to_vec(),
            body: NOT_FOUND_BODY.to_vec(),
        }
    }
}

/// Renders the homepage for the scope's tenant from the tenant's own data.
pub fn serve_homepage(source: &dyn SiteSource, scope: &TenantScope) -> SiteResponse {
    match source.profile(scope) {
        Some(profile) => homepage_response(scope, &profile),
        None => SiteResponse::not_found(),
    }
}

/// Like [`serve_homepage`] for a request-extension lookup. A missing context or a tenant that is
/// not active (unknown or suspended) gets the standard 404.
pub fn serve_homepage_for(
    source: &dyn SiteSource,
    context: Option<&TenantContext>,
) -> SiteResponse {
    match TenantScope::require(context) {
        Ok(scope) => serve_homepage(source, &scope),
        Err(_) => SiteResponse::not_found(),
    }
}

#[cfg(test)]
mod tests;
