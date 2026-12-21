//! The request guard on every console route (ADR-0011 decision 4).
//!
//! A request passes only when all of these hold; otherwise it gets the crate's canonical 404:
//! - the peer (`Request::ip()`) is a loopback address, and the request carries no proxy
//!   forwarding header. The framework already strips `Forwarded` and `X-Forwarded-*` from a peer
//!   that is not a trusted proxy (`laravel-rust-http-0.4.0/src/http/middleware/proxies.rs:95-106`),
//!   and behind a trusted proxy `ip()` is the real client. `X-Real-IP` is not stripped, so a local
//!   reverse proxy that sets it is refused here. A local proxy that is not trusted and sets none
//!   of these still looks like loopback: the `APP_ENV` allowlist is the boundary for that case;
//! - `Request::host()` (port dropped) equals the configured console host, ignoring case;
//! - `Sec-Fetch-Site` is absent, `none` or `same-origin` (a browser marks every cross-site and
//!   same-site request);
//! - for API routes, `X-Tenancy-Console: 1` is present. A cross-origin page cannot send that
//!   header without a CORS preflight, which the console never answers.
//!
//! The page route does not need the header, since a browser cannot add one to a typed URL; it is
//! `GET` only and static, so a cross-site caller gains nothing from it.
//!
//! Framework facts (laravel-rust-http 0.4.0): `Request::ip` is the peer address, or the
//! proxy-reported one behind a trusted proxy (`src/http/request.rs:640-649`, IPv4-mapped IPv6 is
//! canonicalised at `:177-187`); `Request::host` drops the port (`:544-548`); `Request::header`
//! returns the first visible-ASCII value (`:615-619`).

use std::net::IpAddr;
use std::sync::Arc;

use laravel::http::{Middleware, Next, Request, Response};

use crate::middleware::not_found;

/// The header every console API request must carry, with the value `1`.
pub const CONSOLE_HEADER: &str = "x-tenancy-console";

/// Proxy headers that make a request look forwarded; any of them refuses it.
const FORWARDING_HEADERS: [&str; 4] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-real-ip",
];

/// Which console routes a guard protects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardKind {
    /// The HTML page: `GET` or `HEAD` only, no console header needed.
    Page,
    /// JSON endpoints: the console header is required.
    Api,
}

/// What the guard reads from a request, so the rule is tested without the framework.
#[derive(Clone, Copy, Debug)]
pub struct RequestFacts<'a> {
    /// The client address, as `Request::ip()` reports it.
    pub peer: IpAddr,
    /// The host, without its port.
    pub host: &'a str,
    /// Whether the method is `GET` or `HEAD`.
    pub safe_method: bool,
    /// The `Sec-Fetch-Site` header.
    pub sec_fetch_site: Option<&'a str>,
    /// The `X-Tenancy-Console` header.
    pub console_header: Option<&'a str>,
    /// Whether any proxy forwarding header is present.
    pub forwarded: bool,
}

/// Route middleware that refuses every request but a same-origin one from loopback to the
/// configured console host, with the canonical 404.
#[derive(Clone, Debug)]
pub struct ConsoleGuard {
    host: Arc<str>,
    kind: GuardKind,
}

impl ConsoleGuard {
    /// A guard for console routes of `kind`, answering only on `host`.
    pub fn new(host: &str, kind: GuardKind) -> Self {
        Self {
            host: Arc::from(host),
            kind,
        }
    }

    /// Whether a request with these facts may reach the console.
    pub fn admits(&self, facts: &RequestFacts<'_>) -> bool {
        let fetch_ok = match facts.sec_fetch_site {
            None => true,
            Some(site) => {
                site.eq_ignore_ascii_case("none") || site.eq_ignore_ascii_case("same-origin")
            }
        };
        let kind_ok = match self.kind {
            GuardKind::Page => facts.safe_method,
            GuardKind::Api => facts.console_header == Some("1"),
        };
        facts.peer.is_loopback()
            && !facts.forwarded
            && facts.host.eq_ignore_ascii_case(&self.host)
            && fetch_ok
            && kind_ok
    }

    fn allows(&self, request: &Request) -> bool {
        let host = request.host();
        let method = request.method();
        let facts = RequestFacts {
            peer: request.ip(),
            host: &host,
            safe_method: method == "GET" || method == "HEAD",
            sec_fetch_site: request.header("sec-fetch-site"),
            console_header: request.header(CONSOLE_HEADER),
            forwarded: FORWARDING_HEADERS
                .iter()
                .any(|name| request.headers().contains_key(*name)),
        };
        self.admits(&facts)
    }
}

impl Middleware for ConsoleGuard {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        if self.allows(&request) {
            Ok(next.run(request).await)
        } else {
            Ok(not_found())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

    fn good() -> RequestFacts<'static> {
        RequestFacts {
            peer: LOOPBACK,
            host: "127.0.0.1",
            safe_method: true,
            sec_fetch_site: None,
            console_header: Some("1"),
            forwarded: false,
        }
    }

    fn both() -> [ConsoleGuard; 2] {
        [
            ConsoleGuard::new("127.0.0.1", GuardKind::Page),
            ConsoleGuard::new("127.0.0.1", GuardKind::Api),
        ]
    }

    #[test]
    fn a_same_origin_loopback_request_on_the_console_host_passes() {
        for guard in both() {
            assert!(guard.admits(&good()), "{guard:?}");
            for site in ["none", "same-origin", "Same-Origin"] {
                let facts = RequestFacts {
                    sec_fetch_site: Some(site),
                    ..good()
                };
                assert!(guard.admits(&facts), "{guard:?} {site}");
            }
            let v6 = RequestFacts {
                peer: IpAddr::V6(Ipv6Addr::LOCALHOST),
                ..good()
            };
            assert!(guard.admits(&v6));
        }
        let named = ConsoleGuard::new("console.test", GuardKind::Api);
        let upper = RequestFacts {
            host: "CONSOLE.Test",
            ..good()
        };
        assert!(named.admits(&upper));
    }

    #[test]
    fn every_failed_condition_refuses() {
        let refusals = [
            RequestFacts {
                peer: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
                ..good()
            },
            RequestFacts {
                peer: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                ..good()
            },
            RequestFacts {
                host: "evil.test",
                ..good()
            },
            RequestFacts {
                host: "localhost",
                ..good()
            },
            RequestFacts {
                sec_fetch_site: Some("cross-site"),
                ..good()
            },
            RequestFacts {
                sec_fetch_site: Some("same-site"),
                ..good()
            },
            RequestFacts {
                sec_fetch_site: Some(""),
                ..good()
            },
            RequestFacts {
                forwarded: true,
                ..good()
            },
        ];
        for guard in both() {
            for facts in &refusals {
                assert!(!guard.admits(facts), "{guard:?} {facts:?}");
            }
        }
    }

    #[test]
    fn the_api_needs_the_header_and_the_page_needs_a_safe_method() {
        let [page, api] = both();
        for header in [None, Some(""), Some("0"), Some("true")] {
            let facts = RequestFacts {
                console_header: header,
                ..good()
            };
            assert!(!api.admits(&facts), "{header:?}");
            assert!(page.admits(&facts), "{header:?}");
        }
        let post = RequestFacts {
            safe_method: false,
            ..good()
        };
        assert!(!page.admits(&post));
        assert!(api.admits(&post));
    }
}
