//! In front of the whole application: while a tenant is in maintenance, nothing of it answers but
//! `/maintenance`. Every other address of the tenant, whatever the path and method, leads there: a
//! route, a file, an unknown path, a form, a webhook. No route group runs, so no handler, no
//! session and no database of the tenant.
//!
//! It is global middleware of `TenancyServiceProvider`, and names the tenant the way the
//! application does: with the resolver given to `with_http`, or by the host's `domains` row when
//! the application has a resolver step of its own or none. The central domains and the Admin
//! Console's host are left alone.
//!
//! No request gets past it: not a signed one, and not one of the console's own tests.
//!
//! While nobody is in maintenance it costs one look into the [`MaintenanceCache`]. A state that
//! cannot be read is not decided here: the tenant's route groups then refuse, as they always did.

use std::sync::Arc;

use laravel::http::{Middleware, Next, Request, Response};

use super::page::{self, wants_json};
use super::{look, refusal};
use crate::domain::{CentralDomains, Domain};
use crate::maintenance::{MaintenanceCache, MaintenanceScope, MaintenanceSnapshot};
use crate::middleware::resolution::{
    ResolveRequestError, ResolverParts, apply_tenant_headers, request_host, request_parts,
    resolve_cached,
};
use crate::optional::optional;
use crate::request_path::central_name;
use crate::resolver::TenantKey;
use crate::site::{CentralSiteSource, app_has_route, owner};
use crate::storage::StorageSettings;
use crate::tenant::TenantId;

/// The address of the page, below the tenant's own part of the path if it has one.
pub(crate) const PAGE: &str = "/maintenance";

#[derive(Clone)]
pub(crate) struct MaintenanceFront {
    /// `None`: tenants are told apart by the host's row in `domains`.
    resolver: Option<ResolverParts>,
    central: CentralDomains,
    /// Where the tenants' logos are.
    storage: Option<Arc<StorageSettings>>,
}

/// The tenant a request is for, and its two addresses.
struct Visit {
    tenant: TenantId,
    page: String,
    home: String,
}

impl MaintenanceFront {
    pub(crate) fn new(
        resolver: Option<ResolverParts>,
        central: CentralDomains,
        storage: Option<Arc<StorageSettings>>,
    ) -> Self {
        Self {
            resolver,
            central,
            storage,
        }
    }

    /// `None` when the request goes on.
    async fn answer(&self, request: &Request) -> Option<Response> {
        let cache = optional::<MaintenanceCache>().await.ok()??;
        let maybe_page = request.path().ends_with(PAGE);
        let snapshot = match cache.snapshot().await {
            Ok(snapshot) => snapshot,
            // The page says below that it does not know.
            Err(_) if maybe_page => Arc::default(),
            Err(_) => return None,
        };
        let somebody = |(scope, _): (&MaintenanceScope, _)| *scope != MaintenanceScope::Central;
        if !maybe_page && !snapshot.entries().any(somebody) {
            return None;
        }
        let visit = self.visit(request, &snapshot, maybe_page).await?;
        if request.path() != path_of(&visit.page) {
            let state = snapshot.for_tenant(&visit.tenant)?;
            return Some(if wants_json(request) {
                page::json(state)
            } else {
                page::redirect(request, &visit.page)
            });
        }
        // Read anew: another server may know more than this one's cache, and two that disagree
        // would send a visitor to and fro.
        cache.invalidate();
        let Ok(snapshot) = cache.snapshot().await else {
            return Some(refusal(ResolveRequestError::Lookup));
        };
        let Some(state) = snapshot.for_tenant(&visit.tenant) else {
            let host = request.host();
            return (!app_has_route(path_of(&visit.page), &host))
                .then(|| page::redirect(request, &visit.home));
        };
        if wants_json(request) {
            return Some(page::json(state));
        }
        // The page's own question whether maintenance is over needs no look.
        let look = async {
            if request.method().as_str() == "HEAD" {
                look::Look::default()
            } else {
                look::look(&visit.tenant, self.storage.as_deref()).await
            }
        };
        Some(page::page(&visit.tenant, state, look, &visit.home).await)
    }

    /// The active tenant the request is for; `None` for every other request.
    async fn visit(
        &self,
        request: &Request,
        snapshot: &MaintenanceSnapshot,
        maybe_page: bool,
    ) -> Option<Visit> {
        let visit = match &self.resolver {
            Some(resolver) => {
                let parts = request_parts(request, &resolver.tenant_header);
                let key = resolver.resolver.resolve(&parts).ok()??;
                // An id is enough to see that this is not about it, without a lookup.
                if let TenantKey::Id(id) = &key
                    && !maybe_page
                    && snapshot.for_tenant(id).is_none()
                {
                    return None;
                }
                resolver.watch.follow(&resolver.registry).await;
                let context = resolve_cached(
                    &resolver.registry,
                    resolver.resolver.as_ref(),
                    resolver.backend.as_ref(),
                    resolver.loader.as_ref(),
                    &parts,
                )
                .await
                .ok()?;
                let tenant = context.tenant().id.clone();
                Visit {
                    page: resolver.resolver.address(PAGE, &tenant),
                    home: resolver.resolver.address("/", &tenant),
                    tenant,
                }
            }
            None => Visit {
                tenant: by_host(request).await.ok()??,
                page: PAGE.to_owned(),
                home: "/".to_owned(),
            },
        };
        // A tenant named in the path may share the host of the central application.
        let shared = path_of(&visit.home) == "/" && self.is_central(request);
        (!shared).then_some(visit)
    }

    fn is_central(&self, request: &Request) -> bool {
        let Ok(host) = Domain::parse(&request.host()) else {
            return true;
        };
        self.central.is_central(&host) || is_console(&host)
    }
}

/// An address without its query.
fn path_of(address: &str) -> &str {
    address.split('?').next().unwrap_or(address)
}

/// Whether `host` is the Admin Console's.
#[cfg(feature = "admin-console")]
fn is_console(host: &Domain) -> bool {
    let config = laravel::config();
    let console = config.get::<crate::admin_console::AdminSettings>();
    console.is_some_and(|console| {
        console.enabled && Domain::parse(&console.host).is_ok_and(|console| console == *host)
    })
}

#[cfg(not(feature = "admin-console"))]
fn is_console(_: &Domain) -> bool {
    false
}

/// The active tenant that has the request's host as a domain.
async fn by_host(request: &Request) -> laravel::Result<Option<TenantId>> {
    let host = request_host(request).and_then(|host| Domain::parse(&host).ok());
    let Some(host) = host else {
        return Ok(None);
    };
    let name = central_name().await?;
    let conn = laravel::db::connection(&name)?;
    let Some(id) = owner(&conn, &host).await? else {
        return Ok(None);
    };
    let record = CentralSiteSource::new(name).read(&id).await?;
    let active = record.is_some_and(|record| record.status == "active");
    Ok(TenantId::new(id).ok().filter(|_| active))
}

impl Middleware for MaintenanceFront {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(response) = self.answer(&request).await else {
            return Ok(next.run(request).await);
        };
        Ok(match &self.resolver {
            Some(resolver) => apply_tenant_headers(response, &resolver.vary_on),
            None => response,
        })
    }
}
