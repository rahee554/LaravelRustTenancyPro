//! The host a request names, for the domain resolver.

use laravel::http::Request;

use crate::domain::Domain;

/// What `Request::host` answers when nothing in the request names a usable host
/// (`laravel-rust-http-0.5.0/src/http/request.rs:1205`).
const FALLBACK_HOST: &str = "localhost";

/// The host the request names, or `None` when it names none, which the domain resolver refuses.
///
/// `Request::host` hides two cases. With no usable host it answers [`FALLBACK_HOST`], which would
/// reach a tenant that owns `localhost`. And it reads only the first `Host` or `X-Forwarded-Host`
/// header, while a proxy or cache in front may have gone by another one, so different values are
/// refused like a repeated tenant header.
pub(crate) fn request_host(request: &Request) -> Option<String> {
    for name in ["host", "x-forwarded-host"] {
        let mut hosts = request.headers().get_all(name).iter();
        if let Some(first) = hosts.next()
            && hosts.any(|other| other != first)
        {
            return None;
        }
    }
    let host = request.host();
    (host != FALLBACK_HOST || names_fallback_host(request)).then_some(host)
}

/// Whether one of the places `Request::host` reads really says [`FALLBACK_HOST`].
fn names_fallback_host(request: &Request) -> bool {
    let forwarded = request
        .header("x-forwarded-host")
        .and_then(|value| value.split(',').next())
        .map(str::trim);
    [forwarded, request.header("host"), request.uri().host()]
        .into_iter()
        .flatten()
        .any(|raw| Domain::parse(raw).is_ok_and(|domain| domain.as_str() == FALLBACK_HOST))
}
