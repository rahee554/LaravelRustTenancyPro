//! The request as the resolvers see it, and the cache headers of a tenant's response.

use std::net::{IpAddr, SocketAddr};

use laravel::axum::extract::ConnectInfo;
use laravel::http::{Request, Response};

use super::request_host;
use crate::resolver::{RequestParts, tenant_response_headers};

/// The request as the resolver sees it. The peer is the direct connection's IP address (IPv4 stays
/// IPv4 when the server listens on `::`), or `None` when the server did not record one.
///
/// Only values of `tenant_header` and `Origin` are copied, and the raw query string (every
/// occurrence of a header, so the resolver can see duplicates). A value that is not UTF-8 is kept in lossy form, which is never a valid tenant id,
/// so the resolver refuses it instead of the header being dropped.
pub fn request_parts(request: &Request, tenant_header: &str) -> RequestParts {
    let header_pairs = || {
        request
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes()))
    };
    // The `Origin` values are copied too, for the origin resolver. Both kinds are read only when
    // the peer is a trusted proxy, so copying them here is not a trust decision.
    let mut headers = tenant_header_values(header_pairs(), tenant_header);
    headers.extend(tenant_header_values(
        header_pairs(),
        crate::resolver::ORIGIN_HEADER,
    ));
    RequestParts {
        host: request_host(request),
        path: request.path().to_owned(),
        headers,
        peer: direct_peer(request),
        query: request.uri().query().map(str::to_owned),
    }
}

/// The direct peer's address in canonical form, so `::ffff:10.0.0.1` is `10.0.0.1`.
fn direct_peer(request: &Request) -> Option<IpAddr> {
    request
        .extension::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_canonical())
}

/// The occurrences of `tenant_header` among `headers`, in order, with non-UTF-8 values made lossy.
pub(crate) fn tenant_header_values<'a>(
    headers: impl Iterator<Item = (&'a str, &'a [u8])>,
    tenant_header: &str,
) -> Vec<(String, String)> {
    headers
        .filter(|(name, _)| name.eq_ignore_ascii_case(tenant_header))
        .map(|(name, value)| (name.to_owned(), String::from_utf8_lossy(value).into_owned()))
        .collect()
}

/// Adds the tenant cache headers. `Vary` is merged with any the handler set; `Cache-Control` is
/// set only when the handler set none, so a stricter handler choice such as `no-store` stays.
/// `vary_on` is the tenant header, with the resolver's own header when it reads another one.
pub(crate) fn apply_tenant_headers(response: Response, vary_on: &str) -> Response {
    let mut response = response;
    for (name, value) in tenant_response_headers(vary_on) {
        if name == "Vary" {
            let existing: Vec<String> = response
                .headers()
                .get_all("vary")
                .iter()
                .filter_map(|v| v.to_str().ok().map(str::to_owned))
                .collect();
            let merged = if existing.is_empty() {
                value
            } else {
                format!("{}, {value}", existing.join(", "))
            };
            response = response.with_header("vary", merged);
        } else if !response.headers().contains_key("cache-control") {
            response = response.with_header("cache-control", value);
        }
    }
    response
}
