//! URLs on a tenant's own host, from a request, a job or a command.
//!
//! Framework facts (laravel-rust-http 0.5.0): `url::route`, `url::to`, `url::signed_route` and
//! `url::temporary_signed_route` build on the current request's scheme and host, or `APP_URL`
//! outside a request, and on a route's own domain when it has one (`src/routing/url.rs`,
//! `src/routing/signed.rs`, `src/routing/table.rs` `destination`). There is no public way to sign
//! for another host. So plain links are moved to the tenant's host here, while signed links are
//! only returned when the framework itself built them on one of the tenant's hosts: in a request
//! on that host, or for a route in a domain group such as `{tenant}.example.com`. Anywhere else
//! they fail with [`UrlError::NotSignable`].

use std::sync::Arc;

use laravel::routing::RouteHandler;
use laravel::time::Moment;
use laravel::url::RouteParams;

use super::{AppUrl, DomainCache, DomainRules, UrlError};
use crate::domain::Domain;
use crate::impersonation::valid_redirect;
use crate::middleware::TenantContext;
use crate::ops::admin::TenantAdmin;
use crate::signed::with_tenant;
use crate::tenant::TenantId;

/// Finds a tenant's host. Cheap to clone.
#[derive(Clone)]
pub struct TenantUrls {
    admin: Arc<dyn TenantAdmin>,
    rules: DomainRules,
    cache: DomainCache,
}

impl TenantUrls {
    /// URLs for the tenants of `admin`.
    pub fn new(admin: Arc<dyn TenantAdmin>, rules: DomainRules) -> Self {
        Self {
            admin,
            rules,
            cache: DomainCache::default(),
        }
    }

    /// Shares `cache`, so a [`DomainManager`](super::DomainManager) clears it.
    #[must_use]
    pub fn with_cache(mut self, cache: DomainCache) -> Self {
        self.cache = cache;
        self
    }

    /// The origin of a named tenant. Must run inside the application.
    ///
    /// # Errors
    ///
    /// [`UrlError::UnknownTenant`], the store's error, or as [`DomainRules::url_host`].
    pub async fn of(&self, tenant: &TenantId) -> Result<TenantOrigin, UrlError> {
        let set = self
            .cache
            .get_or_load(tenant, || self.admin.tenant_domains(tenant))
            .await?
            .ok_or(UrlError::UnknownTenant)?;
        let host = self.rules.url_host(tenant, &set)?;
        let mut hosts = self.rules.hosts(tenant, &set);
        hosts.push(host.clone());

        let app = AppUrl::parse(&laravel::config().app.url);
        // Only the scheme is taken from the current request, never its host or port.
        let https = app.https || laravel::url::to("/").starts_with("https://");
        Ok(TenantOrigin {
            tenant: tenant.clone(),
            origin: app.origin(&host, https),
            hosts,
        })
    }

    /// The origin of the current tenant: `request.extension::<TenantContext>()`.
    ///
    /// # Errors
    ///
    /// [`UrlError::NoTenant`] without one, else as [`of`](Self::of).
    pub fn current<'s>(
        &'s self,
        context: Option<&TenantContext>,
    ) -> impl Future<Output = Result<TenantOrigin, UrlError>> + Send + use<'s> {
        let tenant = context.map(|context| context.tenant().id.clone());
        async move { self.of(&tenant.ok_or(UrlError::NoTenant)?).await }
    }
}

/// One tenant's origin, ready to build URLs.
#[derive(Debug, Clone)]
pub struct TenantOrigin {
    tenant: TenantId,
    origin: String,
    /// Hosts that are this tenant's; a signed URL must be on one.
    hosts: Vec<Domain>,
}

impl TenantOrigin {
    /// `scheme://host[:port]`, with no trailing slash.
    pub fn as_str(&self) -> &str {
        &self.origin
    }

    /// `path` on the tenant's host.
    ///
    /// # Errors
    ///
    /// [`UrlError::BadPath`] unless [`valid_redirect`] accepts `path`.
    pub fn to(&self, path: &str) -> Result<String, UrlError> {
        if !valid_redirect(path) {
            return Err(UrlError::BadPath);
        }
        Ok(format!("{}{path}", self.origin))
    }

    /// The route of `handler` on the tenant's host.
    ///
    /// # Errors
    ///
    /// As [`laravel::url::route`].
    #[track_caller]
    pub fn route<H, T>(&self, handler: H, parameters: impl RouteParams) -> laravel::Result<String>
    where
        H: RouteHandler<T>,
    {
        let built = laravel::url::route(handler, parameters)?;
        let (_, path) = split(&built);
        Ok(if path.starts_with('/') {
            format!("{}{path}", self.origin)
        } else if path.is_empty() {
            self.origin.clone()
        } else {
            format!("{}/{path}", self.origin)
        })
    }

    /// A signed URL bound to the tenant; protect the route with
    /// [`ValidateTenantSignature`](super::ValidateTenantSignature).
    ///
    /// # Errors
    ///
    /// A parameter named `_tenant`, [`UrlError::NotSignable`] when the framework built the URL on
    /// another host, and as [`laravel::url::signed_route`].
    #[track_caller]
    pub fn signed_route<H, T>(
        &self,
        handler: H,
        parameters: Vec<(String, String)>,
    ) -> laravel::Result<String>
    where
        H: RouteHandler<T>,
    {
        let named = with_tenant(parameters, Some(&self.tenant)).map_err(failure)?;
        self.on_tenant_host(laravel::url::signed_route(handler, named)?)
    }

    /// A signed URL, as [`signed_route`](Self::signed_route), that stops working at `expiration`.
    ///
    /// # Errors
    ///
    /// As [`signed_route`](Self::signed_route).
    #[track_caller]
    pub fn temporary_signed_route<H, T>(
        &self,
        handler: H,
        expiration: impl Into<Moment>,
        parameters: Vec<(String, String)>,
    ) -> laravel::Result<String>
    where
        H: RouteHandler<T>,
    {
        let named = with_tenant(parameters, Some(&self.tenant)).map_err(failure)?;
        let url = laravel::url::temporary_signed_route(handler, expiration, named)?;
        self.on_tenant_host(url)
    }

    fn on_tenant_host(&self, url: String) -> laravel::Result<String> {
        let (authority, _) = split(&url);
        match Domain::parse(authority) {
            Ok(host) if self.hosts.contains(&host) => Ok(url),
            _ => Err(failure(UrlError::NotSignable)),
        }
    }
}

fn failure(err: impl std::fmt::Display) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// The authority of an absolute URL, and what follows it.
fn split(url: &str) -> (&str, &str) {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()))
}

#[cfg(test)]
#[path = "links_tests.rs"]
mod tests;
