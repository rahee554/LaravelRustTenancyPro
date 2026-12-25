//! Redirects a tenant's other domains to its primary one.
//!
//! Framework facts (laravel-rust-http 0.5.0): `Request::host` is the host without its port and,
//! behind a trusted proxy, the forwarded one; `Request::uri` is the URI as sent
//! (`src/http/request.rs`); `Redirect::to(..).status(..)` sets the `Location` header
//! (`src/http/redirect.rs`).

use std::sync::Arc;

use laravel::http::{IntoResponse, Middleware, Next, Redirect, Request, Response};

use super::context::TenantContext;
use super::not_found::not_found;
use crate::ops::admin::TenantAdmin;
use crate::urls::{AppUrl, DomainCache, DomainRules, RedirectRequest};

/// Put it on tenant routes, behind the step that resolves the tenant.
///
/// A `GET` or `HEAD` on one of the tenant's stored domains that is not its primary one is sent to
/// the same path and query on the primary one. Everything else is served: other methods, a tenant
/// without a primary domain, a host that is not one of the tenant's domains (path or header
/// tenancy), a request with a valid signature (the signature covers the host, so redirecting would
/// break it), and, with a warning in the log, a failed domain lookup or an unusable primary
/// domain. A request without a tenant gets the canonical 404.
///
/// The target host is only ever the tenant's stored primary domain.
#[derive(Clone)]
pub struct RedirectToPrimaryDomain {
    admin: Arc<dyn TenantAdmin>,
    rules: DomainRules,
    cache: DomainCache,
    permanent: bool,
    except: Vec<String>,
}

impl RedirectToPrimaryDomain {
    /// Redirects with `302 Found`.
    pub fn new(admin: Arc<dyn TenantAdmin>, rules: DomainRules) -> Self {
        Self {
            admin,
            rules,
            cache: DomainCache::default(),
            permanent: false,
            except: Vec::new(),
        }
    }

    /// Shares `cache`, so a [`DomainManager`](crate::urls::DomainManager) clears it.
    #[must_use]
    pub fn with_cache(mut self, cache: DomainCache) -> Self {
        self.cache = cache;
        self
    }

    /// The domain cache of this middleware.
    pub fn cache(&self) -> &DomainCache {
        &self.cache
    }

    /// Redirects with `301 Moved Permanently`. Browsers keep it after the primary domain changes.
    #[must_use]
    pub fn permanent(mut self) -> Self {
        self.permanent = true;
        self
    }

    /// Serves paths that start with `prefix` on every domain, such as `/.well-known/`.
    #[must_use]
    pub fn except(mut self, prefix: impl Into<String>) -> Self {
        self.except.push(prefix.into());
        self
    }

    async fn location(
        &self,
        context: &TenantContext,
        method: &str,
        host: &str,
        https: bool,
        path_and_query: &str,
    ) -> Option<String> {
        let tenant = &context.tenant().id;
        let loaded = self
            .cache
            .get_or_load(tenant, || self.admin.tenant_domains(tenant))
            .await;
        let set = match loaded {
            Ok(set) => set?,
            Err(error) => {
                tracing::warn!("tenant {tenant}: domains not read, not redirecting: {error}");
                return None;
            }
        };
        if self.rules.primary(tenant, &set).is_err() {
            tracing::warn!("tenant {tenant}: the primary domain is unusable, not redirecting");
        }
        let app = AppUrl::parse(&laravel::config().app.url);
        let request = RedirectRequest {
            method,
            host,
            https,
            path_and_query,
        };
        self.rules.redirect_location(tenant, &set, &app, &request)
    }
}

impl Middleware for RedirectToPrimaryDomain {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(context) = request.extension::<TenantContext>().cloned() else {
            return Ok(not_found());
        };
        let method = request.method().as_str().to_owned();
        let skip = !matches!(method.as_str(), "GET" | "HEAD")
            || self.except.iter().any(|p| request.path().starts_with(p))
            || request.has_valid_signature();
        if skip {
            return Ok(next.run(request).await);
        }
        let host = request.host();
        let https = request.is_secure();
        let path = request
            .uri()
            .path_and_query()
            .map_or("/", |path| path.as_str())
            .to_owned();
        match self.location(&context, &method, &host, https, &path).await {
            Some(location) => {
                let status: u16 = if self.permanent { 301 } else { 302 };
                Ok(Redirect::to(location).status(status).into_response())
            }
            None => Ok(next.run(request).await),
        }
    }
}

#[cfg(test)]
#[path = "primary_domain_tests.rs"]
mod tests;
