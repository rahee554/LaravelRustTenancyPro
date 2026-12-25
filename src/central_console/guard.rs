//! The page's own request rules (ADR-0011 decision 4), below the Admin Console's.
//!
//! [`is_local`] holds for every address of the test page and for the tenant probes:
//! - the peer (`Request::ip()`) is a loopback address, and the request carries no proxy
//!   forwarding header. The framework already strips `Forwarded` and `X-Forwarded-*` from a peer
//!   that is not a trusted proxy (`laravel-rust-http-0.5.0/src/http/middleware/proxies.rs:95-106`),
//!   and behind a trusted proxy `ip()` is the real client. `X-Real-IP` is not stripped, so a local
//!   reverse proxy that sets it is refused here. A local proxy that is not trusted and sets none
//!   of these still looks like loopback: the `APP_ENV` allowlist and the console's sign-in are the
//!   boundary for that case;
//! - `Sec-Fetch-Site` is absent, `none` or `same-origin` (a browser marks every cross-site and
//!   same-site request).
//!
//! The console's host, session, role, CSRF token and `Origin` are checked by the Admin Console.
//! A tenant probe answers on a tenant's host instead: there the request must already be inside the
//! tenant's scope, so an unknown host was refused before the guard, and it must carry the pass
//! that only this server has ([`ProbeAccess`](super::access::ProbeAccess)).
//!
//! Framework facts (laravel-rust-http 0.5.0): `Request::ip` is the peer address, or the
//! proxy-reported one behind a trusted proxy (`src/http/request.rs:648-657`, IPv4-mapped IPv6 is
//! canonicalised at `:178-188`); `Request::header` returns the first visible-ASCII value
//! (`:623-627`).

use std::net::IpAddr;

use laravel::http::{Middleware, Next, Request, Response};

use crate::admin_console::token_matches;
use crate::middleware::{TenantContext, not_found};
use crate::secret::Secret;

/// The header that carries the pass on every request for a tenant probe.
pub(super) const PASS_HEADER: &str = "x-tenancy-console";

/// Response headers of every probe: never cached, framed or sniffed, and nothing may be loaded.
const SECURITY_HEADERS: [(&str, &str); 5] = [
    ("Cache-Control", "no-store"),
    ("X-Content-Type-Options", "nosniff"),
    ("X-Frame-Options", "DENY"),
    ("Referrer-Policy", "no-referrer"),
    (
        "Content-Security-Policy",
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    ),
];

/// Proxy headers that make a request look forwarded; any of them refuses it.
const FORWARDING_HEADERS: [&str; 4] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-real-ip",
];

/// What the rules read from a request, so they are tested without the framework.
#[derive(Clone, Copy, Debug)]
struct RequestFacts<'a> {
    /// The client address, as `Request::ip()` reports it.
    peer: IpAddr,
    /// The `Sec-Fetch-Site` header.
    sec_fetch_site: Option<&'a str>,
    /// Whether any proxy forwarding header is present.
    forwarded: bool,
    /// Whether the pass is the right one.
    passed: bool,
    /// Whether the tenancy middleware resolved a tenant for this request.
    in_tenant: bool,
}

impl<'a> RequestFacts<'a> {
    fn of(request: &'a Request, pass: Option<&Secret>) -> Self {
        let sent = request.header(PASS_HEADER).unwrap_or_default();
        Self {
            peer: request.ip(),
            sec_fetch_site: request.header("sec-fetch-site"),
            forwarded: FORWARDING_HEADERS
                .iter()
                .any(|name| request.headers().contains_key(*name)),
            passed: pass.is_some_and(|pass| token_matches(sent, pass)),
            in_tenant: request.extension::<TenantContext>().is_some(),
        }
    }

    /// Whether the caller is a program or page on this machine, and no other site sent it.
    fn is_local(&self) -> bool {
        let fetch_ok = self.sec_fetch_site.is_none_or(|site| {
            site.eq_ignore_ascii_case("none") || site.eq_ignore_ascii_case("same-origin")
        });
        self.peer.is_loopback() && !self.forwarded && fetch_ok
    }

    /// Whether this may reach the route group of a probe.
    fn may_enter(&self) -> bool {
        self.is_local() && self.passed
    }

    /// Whether this may reach a probe.
    fn may_probe(&self) -> bool {
        self.may_enter() && self.in_tenant
    }
}

/// Whether the caller is on this machine, not forwarded and not sent by another site.
pub(super) fn is_local(request: &Request) -> bool {
    RequestFacts::of(request, None).is_local()
}

/// Whether a request for a probe may go on to its route group, before a tenant is resolved and
/// before the `web` group starts a session.
pub(super) fn may_enter(request: &Request, pass: &Secret) -> bool {
    RequestFacts::of(request, Some(pass)).may_enter()
}

/// Route middleware of the probes: refuses with the canonical 404.
#[derive(Clone, Debug)]
pub(super) struct ProbeGuard {
    pass: Secret,
}

impl ProbeGuard {
    pub(super) const fn new(pass: Secret) -> Self {
        Self { pass }
    }
}

impl Middleware for ProbeGuard {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if RequestFacts::of(&request, Some(&self.pass)).may_probe() {
            Ok(next.run(request).await.with_headers(SECURITY_HEADERS))
        } else {
            Ok(not_found())
        }
    }
}

#[cfg(test)]
mod tests;
