//! The package's own `/` for tenant domains (`TenancyServiceProvider::with_homepage`): one global
//! middleware that fills the gap where the application has no route. It adds no route, so an
//! application route is never replaced.
//!
//! It finds the tenant by the request's host in the central `domains` table and reads its row, with
//! no cache. Whatever it cannot serve goes on unchanged, so off, unknown, inactive, suspended and a
//! database error all look like an application without it. A tenant in maintenance does not get
//! here: [`MaintenanceFront`](crate::middleware::MaintenanceFront) runs before it. When that
//! could not read whether the tenant is, no homepage is shown either.

use std::sync::Arc;

use laravel::db::{Connection, col};
use laravel::http::{Method, Middleware, Next, Request, Response};

use super::claimed::{app_claims, public_file};
use super::{ASSET_PREFIX, CentralSiteSource, SiteSource, homepage_response, serve_asset};
use crate::backend::TenancyBackend;
use crate::domain::{CentralDomains, Domain};
use crate::maintenance::MaintenanceCache;
use crate::middleware::request_host;
use crate::optional::optional;
use crate::scope::TenantScope;
use crate::storage::StorageSettings;
use crate::tenant::TenantId;

/// Registered when the middleware is, so the console can say where homepages are served.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HomepageMounted;

#[derive(Debug, Clone)]
pub(crate) struct HomepageFront {
    central: CentralDomains,
    storage: Arc<StorageSettings>,
}

/// What a request asks of us.
struct Wanted {
    host: Domain,
    /// `None` for the homepage itself, else the decoded asset path.
    asset: Option<String>,
}

impl HomepageFront {
    pub(crate) fn new(central: CentralDomains, storage: StorageSettings) -> Self {
        Self {
            central,
            storage: Arc::new(storage),
        }
    }

    /// The central domains and the tenants' storage.
    pub(crate) fn places(&self) -> (CentralDomains, Arc<StorageSettings>) {
        (self.central.clone(), self.storage.clone())
    }

    fn wanted(&self, request: &Request) -> Option<Wanted> {
        if *request.method() != Method::GET && *request.method() != Method::HEAD {
            return None;
        }
        let path = request.path();
        let asset = match path {
            "/" => None,
            _ => Some(decode(path.strip_prefix(ASSET_PREFIX)?)?),
        };
        let host = homepage_host(request)?;
        if self.central.is_central(&host) || app_claims(path, host.as_str()) {
            return None;
        }
        // The application's own `public/` file wins, like its routes.
        if asset.as_deref().is_some_and(public_file) {
            return None;
        }
        Some(Wanted { host, asset })
    }

    async fn answer(&self, wanted: Wanted) -> laravel::Result<Option<Response>> {
        let name = laravel::config().database.default.clone();
        let conn = laravel::db::connection(&name)?;
        let Some(id) = owner(&conn, &wanted.host).await? else {
            return Ok(None);
        };
        let central = CentralSiteSource::new(name);
        let Some(record) = central.read(&id).await? else {
            return Ok(None);
        };
        let Ok(id) = TenantId::new(&id) else {
            return Ok(None);
        };
        if record.status != "active" || in_maintenance(&id).await? {
            return Ok(None);
        }
        let scope = TenantScope::of_active(id);
        let profile = match optional::<dyn SiteSource + Send + Sync>().await? {
            Some(own) => own.profile(&scope),
            None => record.on.then(|| record.draft.check().ok()).flatten(),
        };
        let Some(profile) = profile else {
            return Ok(None);
        };
        let site = match wanted.asset {
            None => homepage_response(&scope, &profile),
            // Only the logo the page names: this opt-in publishes nothing else of the tenant's disk.
            Some(path) if profile.logo() == Some(path.as_str()) => {
                serve_asset(&scope, &self.storage, &path)
            }
            Some(_) => return Ok(None),
        };
        if site.status != 200 {
            return Ok(None);
        }
        Ok(Some(
            Response::from(site).with_header("cache-control", "no-cache"),
        ))
    }
}

impl Middleware for HomepageFront {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if let Some(wanted) = self.wanted(&request) {
            match self.answer(wanted).await {
                Ok(Some(response)) => return Ok(response),
                Ok(None) => {}
                // The error's text may hold connection details.
                Err(_) => tracing::warn!("a tenant homepage could not be read"),
            }
        }
        Ok(next.run(request).await)
    }
}

/// The host of the request by the resolver's own reading: differing or missing hosts name nobody.
fn homepage_host(request: &Request) -> Option<Domain> {
    Domain::parse(&request_host(request)?).ok()
}

/// The tenant that has `host` as a domain.
pub(crate) async fn owner(conn: &Connection, host: &Domain) -> laravel::Result<Option<String>> {
    if let Some(backend) = optional::<dyn TenancyBackend>().await? {
        return backend
            .tenant_for_domain(host)
            .await
            .map_err(|error| laravel::Error::msg(error.to_string()));
    }
    let row = conn
        .table("domains")
        .select(["tenant_id"])
        .filter(col("domain").eq(host.as_str()))
        .first::<(String,)>()
        .await?;
    Ok(row.map(|(id,)| id))
}

/// By the cache [`MaintenanceFront`](crate::middleware::MaintenanceFront) asks, so the two agree.
async fn in_maintenance(id: &TenantId) -> laravel::Result<bool> {
    let Some(cache) = optional::<MaintenanceCache>().await? else {
        return Ok(false);
    };
    let state = cache.tenant(id).await;
    Ok(state
        .map_err(|error| laravel::Error::msg(error.to_string()))?
        .is_some())
}

/// Percent-decodes a path; `None` when it is not valid. `serve_asset` validates the result.
fn decode(path: &str) -> Option<String> {
    let mut bytes = path.bytes();
    let mut out = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let digit = |b: Option<u8>| b.and_then(|b| char::from(b).to_digit(16));
        let (high, low) = (digit(bytes.next())?, digit(bytes.next())?);
        out.push(u8::try_from(high * 16 + low).ok()?);
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A proxy in front may have gone by the other host. The framework's test client keeps only the
    /// last value of a header, so these requests are built by hand.
    #[test]
    fn a_request_with_two_different_hosts_names_no_homepage() {
        let named = |hosts: &[&str]| {
            let mut http = laravel::axum::http::Request::builder().uri("/");
            for host in hosts {
                http = http.header("host", *host);
            }
            let body = laravel::axum::body::Body::empty();
            let request = Request::from_http(http.body(body).expect("valid request"));
            homepage_host(&request).map(|host| host.as_str().to_owned())
        };
        assert_eq!(named(&["alpha.test"]).as_deref(), Some("alpha.test"));
        assert!(named(&["alpha.test", "alpha.test"]).is_some());
        assert_eq!(named(&["alpha.test", "bravo.test"]), None);
        assert_eq!(named(&["bravo.test", "alpha.test"]), None);
    }

    #[test]
    fn asset_paths_are_decoded_or_refused() {
        assert_eq!(decode("a%20b.png").as_deref(), Some("a b.png"));
        assert_eq!(decode("%2e%2e%2fx.png").as_deref(), Some("../x.png"));
        for bad in ["%", "%2", "%zz", "%ff"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }
}
