//! HTTP wiring for the tenant site (feature `laravel`, SITE-001-F1).
//!
//! Framework facts (laravel-rust-http 0.5.0, verified in the registry source):
//! - A handler is any `Clone + Send + Sync + 'static` closure whose arguments are extractors and
//!   whose future returns an `IntoResponse` (`src/routing/handler.rs:132-175`); `Request` is an
//!   extractor (`src/http/request.rs:972`) and must be the last argument.
//! - `{*path}` is a wildcard parameter that spans segments (`src/routing/pattern.rs:140-166`;
//!   `laravel-rust-0.5.0/docs/routing.md:218-224`). `Request::route` reads it
//!   (`src/routing/request.rs:95`). Values come from axum's `RawPathParams`, which percent-decodes
//!   them, and a value that is not UTF-8 is answered 404 before the handler
//!   (`src/routing/table.rs:1026-1031`). The decoded value is validated by `serve_asset`, so
//!   `..%2F` is refused like `../`.
//! - `Router::middleware(..).group(..)` attaches middleware to a group (`src/routing/router.rs:345`,
//!   `:543`); route middleware runs inside its group's (`src/routing/table.rs:839-840`).

use std::fmt;
use std::sync::Arc;

use laravel::http::{IntoMiddleware, Request, Response, StatusCode};
use laravel::routing::Router;

use super::{
    CentralSiteSource, SiteResponse, SiteSource, homepage_response, serve_asset, serve_homepage_for,
};
use crate::domain::CentralDomains;
use crate::middleware::{NOT_FOUND_STATUS, TenantConnection, TenantContext, not_found};
use crate::routes::tenant_only;
use crate::scope::TenantScope;
use crate::storage::StorageSettings;

/// The homepage route.
pub const HOMEPAGE_ROUTE: &str = "/";
/// The asset route: [`ASSET_PREFIX`](super::ASSET_PREFIX) followed by a wildcard path.
pub const ASSET_ROUTE: &str = "/site/assets/{*path}";

/// Sends a [`SiteResponse`]. A 404 becomes exactly the canonical [`not_found`] response, so a
/// site 404 and a middleware refusal cannot differ. A status that is not a valid HTTP status (the
/// fields are public) becomes a 500 rather than a panic.
impl From<SiteResponse> for Response {
    fn from(site: SiteResponse) -> Self {
        if site.status == NOT_FOUND_STATUS {
            return not_found();
        }
        let Ok(status) = StatusCode::from_u16(site.status) else {
            return Response::new(laravel::abort(500));
        };
        let mut response = Response::new(site.body)
            .with_status(status)
            .with_header("content-type", site.content_type);
        for (name, value) in site.headers {
            response = response.with_header(name, value);
        }
        response
    }
}

#[derive(Clone)]
enum Source {
    Own(Arc<dyn SiteSource + Send + Sync>),
    Central(CentralSiteSource),
}

/// What the site routes serve: the profile source and the tenants' storage settings.
#[derive(Clone)]
pub struct SiteRoutes {
    source: Source,
    storage: Arc<StorageSettings>,
}

impl fmt::Debug for SiteRoutes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SiteRoutes")
            .field("storage", &self.storage)
            .finish_non_exhaustive()
    }
}

impl SiteRoutes {
    /// Serves profiles from `source` and assets from the tenant roots of `storage`.
    pub fn new(source: Arc<dyn SiteSource + Send + Sync>, storage: StorageSettings) -> Self {
        Self {
            source: Source::Own(source),
            storage: Arc::new(storage),
        }
    }

    /// Serves the homepages kept in the central registry, which the Admin Console edits.
    pub fn central(source: CentralSiteSource, storage: StorageSettings) -> Self {
        Self {
            source: Source::Central(source),
            storage: Arc::new(storage),
        }
    }

    async fn homepage(&self, context: Option<TenantContext>) -> Response {
        let central = match &self.source {
            Source::Own(own) => {
                return serve_homepage_for(own.as_ref(), context.as_ref()).into();
            }
            Source::Central(central) => central,
        };
        let Ok(scope) = TenantScope::require(context.as_ref()) else {
            return not_found();
        };
        match central.profile(&scope).await {
            Ok(Some(profile)) => Response::from(homepage_response(&scope, &profile))
                .with_header("cache-control", "no-cache"),
            Ok(None) => not_found(),
            Err(_) => {
                tracing::warn!("a tenant homepage could not be read");
                not_found()
            }
        }
    }

    fn asset(&self, request: &Request) -> Response {
        let Ok(scope) = TenantScope::require(request.extension::<TenantContext>()) else {
            return not_found();
        };
        match request.route("path") {
            Some(path) => serve_asset(&scope, &self.storage, path).into(),
            None => not_found(),
        }
    }
}

/// Registers `GET /` (the scope's tenant's homepage) and `GET /site/assets/{*path}` (its assets)
/// behind `resolver`, then the tenant-only guards of [`tenant_only`]: a central host, an unknown
/// host, a tenant that is not servable, a tenant without a profile and a missing asset all get
/// the canonical not-found response.
///
/// `resolver` is the tenant resolution step, normally `InitializeTenancy`; it is what adds the
/// tenant `Vary` header to every response, refusals included. Register this through
/// `Routing::routes`, not `Routing::web`: the `web` group's `StartSession` would add a session
/// cookie to a resolved tenant's 404 but not to an unknown host's, so the two would differ, and
/// the site needs no session. In `web` the provider's resolver also runs, so a second one would
/// resolve twice.
pub fn site_routes(
    router: &mut Router,
    resolver: impl IntoMiddleware,
    central: &CentralDomains,
    tenancy: &TenantConnection,
    site: SiteRoutes,
) {
    router.middleware(resolver).group(|r| {
        tenant_only(r, central, tenancy, |r| {
            let homepage = site.clone();
            r.get(HOMEPAGE_ROUTE, move |request: Request| {
                let context = request.extension::<TenantContext>().cloned();
                async move { homepage.homepage(context).await }
            });
            r.get(ASSET_ROUTE, move |request: Request| async move {
                site.asset(&request)
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::ASSET_PREFIX;

    #[test]
    fn the_asset_route_serves_the_asset_prefix() {
        assert_eq!(ASSET_ROUTE, format!("{ASSET_PREFIX}{{*path}}"));
    }

    #[test]
    fn a_site_404_is_sent_as_the_canonical_not_found() {
        let sent = Response::from(SiteResponse::not_found());
        let canonical = not_found();
        assert_eq!(sent.status(), canonical.status());
        assert_eq!(sent.headers(), canonical.headers());
    }

    #[test]
    fn an_invalid_status_is_a_500_not_a_panic() {
        let site = SiteResponse {
            status: 42,
            ..SiteResponse::not_found()
        };
        assert_eq!(Response::from(site).status(), 500);
    }

    #[test]
    fn a_200_keeps_its_content_type_and_headers() {
        let site = SiteResponse {
            status: 200,
            content_type: "image/png",
            headers: vec![("X-Content-Type-Options", "nosniff")],
            body: vec![1, 2, 3],
        };
        let sent = Response::from(site);
        assert_eq!(sent.status(), 200);
        assert_eq!(sent.headers()["content-type"], "image/png");
        assert_eq!(sent.headers()["x-content-type-options"], "nosniff");
    }
}
