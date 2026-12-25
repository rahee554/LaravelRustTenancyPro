//! Tenant homepages as the console sees them: whose they are, and what a new tenant starts with.

use laravel::db::Connection;

use super::store::defaults;
use crate::optional::optional;
use crate::site::{CentralSiteSource, SiteSource};

/// Said instead of a form when the application registered its own `SiteSource`.
pub(crate) const BY_APPLICATION: &str = "The homepage is managed by the application: it registered \
     its own `SiteSource`, which wins over this console.";

pub(crate) fn central() -> CentralSiteSource {
    CentralSiteSource::new(laravel::config().database.default.clone())
}

pub(crate) async fn managed_by_application() -> laravel::Result<bool> {
    Ok(optional::<dyn SiteSource + Send + Sync>().await?.is_some())
}

/// Turns a just created tenant's homepage on when the owner's default says so.
pub(crate) async fn apply_default(conn: &Connection, id: &str) -> laravel::Result<()> {
    if defaults::is_on(conn, defaults::NEW_HOMEPAGE).await? {
        start(id, true).await?;
    }
    Ok(())
}

/// Sets what a new tenant starts with.
pub(crate) async fn start(id: &str, on: bool) -> laravel::Result<()> {
    central().switch(id, on).await
}
