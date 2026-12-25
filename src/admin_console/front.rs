//! `AdminFront`, the console's one global middleware. Checks 1 to 5 of ADR-0013 section 2 are
//! here and use no database. A request that fails them goes on unchanged.

use std::net::{IpAddr, SocketAddr};

use ipnet::IpNet;
use laravel::axum::extract::ConnectInfo;
use laravel::http::{Method, Middleware, Next, Request, Response};

use super::access::{self, Answer};
use super::routes::{self, AdminRoute, Handler};
use super::start::Switch;
use crate::middleware::TenantContext;
use crate::secret::Secret;

/// Answers below [`PREFIX`](routes::PREFIX) and steps aside for everything else.
#[derive(Debug)]
pub(crate) struct AdminFront {
    switch: Switch,
}

/// A request that passed checks 1 to 5 and names a route. It has not been authenticated.
#[derive(Debug)]
pub(crate) struct Arrival {
    pub(crate) route: &'static AdminRoute,
    /// The link's selector or the tenant id the path names.
    pub(crate) param: Option<String>,
    /// The query string, for search and paging.
    pub(crate) query: String,
    /// The client's address, for the audit log.
    pub(crate) client: IpAddr,
    pub(crate) host: String,
    pub(crate) loopback: bool,
    pub(crate) https: bool,
    /// Whether the test page is on and answers this caller.
    #[cfg_attr(not(feature = "central-console"), allow(dead_code))]
    pub(crate) tests: bool,
    /// `TENANCY_PRO_ADMIN_TOKEN`, under which links and sessions are stored.
    pub(crate) key: Secret,
    /// The server's time, read once.
    pub(crate) now: i64,
}

impl AdminFront {
    pub(crate) const fn new(switch: Switch) -> Self {
        Self { switch }
    }

    /// Checks 1 to 5, and the path and method of check 6.
    fn arrival(&self, request: &Request) -> Option<Arrival> {
        let armed = self.switch.0.get()?;
        let mount = &armed.mount;
        // Central only: never with a tenant already chosen for the request.
        if !routes::inside(request.path()) || request.extension::<TenantContext>().is_some() {
            return None;
        }
        if !request.host().eq_ignore_ascii_case(&mount.host) || !single_forwarded(request) {
            return None;
        }
        let peer: Option<IpAddr> = request
            .extension::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        let headers = request
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes()));
        let client = mount.network.admits(peer, headers).ok()?;
        let https = over_https(request, peer, &mount.network.proxies);
        let local_peer = peer.is_some_and(|ip| ip.to_canonical().is_loopback());
        if !https && !(mount.loopback && local_peer) {
            return None;
        }
        let (route, param) = routes::find(request.method(), request.path())?;
        if !fetch_allowed(request, route.handler) {
            return None;
        }
        // The test page's own conditions come on top: without them its addresses are unknown.
        let tests = armed.tests && on_this_machine(request);
        if route.handler.is_test() && !tests {
            return None;
        }
        Some(Arrival {
            route,
            param,
            query: request.uri().query().unwrap_or_default().to_owned(),
            client,
            host: mount.host.clone(),
            loopback: mount.loopback,
            https,
            tests,
            key: armed.key.clone(),
            now: super::now(),
        })
    }
}

/// The test page answers only a caller on this machine, through no proxy (ADR-0011 decision 4).
#[cfg(feature = "central-console")]
fn on_this_machine(request: &Request) -> bool {
    crate::central_console::is_local(request)
}

#[cfg(not(feature = "central-console"))]
const fn on_this_machine(_: &Request) -> bool {
    false
}

/// HTTPS only when a listed proxy says so. The framework's own answer falls back to the scheme
/// written in the request line, which any client chooses, and it reports no TLS of its own.
fn over_https(request: &Request, peer: Option<IpAddr>, proxies: &[IpNet]) -> bool {
    let listed = peer.is_some_and(|ip| {
        let ip = ip.to_canonical();
        proxies.iter().any(|network| network.contains(&ip))
    });
    listed
        && request
            .header("x-forwarded-proto")
            .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
}

/// The framework takes the first of several forwarded hosts or schemes, so more than one value
/// is refused.
fn single_forwarded(request: &Request) -> bool {
    ["x-forwarded-host", "x-forwarded-proto"]
        .into_iter()
        .all(|name| {
            let mut values = request.headers().get_all(name).iter();
            let first = values.next();
            values.next().is_none() && first.is_none_or(|v| !v.as_bytes().contains(&b','))
        })
}

/// `Sec-Fetch-Site`, when present, is `same-origin` or `none`. The sign-in page alone may also be
/// navigated to from another site, because the operator may click the link in another program.
fn fetch_allowed(request: &Request, handler: Handler) -> bool {
    let mut sites = request.headers().get_all("sec-fetch-site").iter();
    let Some(site) = sites.next() else {
        return true;
    };
    if sites.next().is_some() {
        return false;
    }
    match site.as_bytes() {
        b"same-origin" | b"none" => true,
        b"cross-site" | b"same-site" => {
            handler == Handler::SignInPage
                && request.method() == Method::GET
                && request.header("sec-fetch-mode") == Some("navigate")
        }
        _ => false,
    }
}

impl Middleware for AdminFront {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let Some(arrival) = self.arrival(&request) else {
            return Ok(next.run(request).await);
        };
        match access::answer(&arrival, &mut request).await {
            Answer::Response(response) => Ok(response),
            Answer::StepAside => Ok(next.run(request).await),
        }
    }
}
