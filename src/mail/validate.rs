//! Input checks for tenant mail: header-safe text, plain recipients and an `https` endpoint that
//! cannot reach this machine or a private network. Also the redacted form of an endpoint for
//! `Debug`.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::database::split_endpoint;
use crate::domain::Domain;

#[cfg(test)]
mod tests;

/// No control characters (CR and LF would start a new header).
pub(super) fn clean(text: &str) -> bool {
    !text.chars().any(|c| c.is_control())
}

/// An `https://` URL whose authority is a public host, optionally with a port, and has no userinfo
/// (`user:pass@`). The authority is split with the crate's one endpoint parser
/// ([`split_endpoint`], also used for tenant database hosts), and a name is checked with the
/// tenant-domain normalizer ([`Domain::parse`]), so the mail filter, the middleware and tenant
/// identification agree on what a host is. Refused, so a tenant cannot aim the application's
/// server-side request at its own network (SSRF):
/// - an IPv4 literal that is not a canonical dotted quad (`127.1`, `0177.0.0.1`, `0x7f.1`,
///   `2130706433`): any host made only of digits and dots must be canonical, and any other host
///   whose last label is a number is refused by the normalizer;
/// - a canonical IPv4 or bracketed IPv6 address that is not public (see [`special_v4`] and
///   [`special_v6`]);
/// - a name without a dot, or one under `localhost`, `local`, `localdomain`, `internal`, `lan` or
///   `home.arpa`.
///
/// A DNS name that resolves to a private address is not caught here; the transport must pin or
/// re-check the resolved address.
pub(super) fn endpoint_ok(endpoint: &str) -> bool {
    let Some(rest) = endpoint.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    clean(endpoint) && !authority.contains(['@', '\\']) && public_host(authority)
}

/// Name suffixes that never belong to a public service.
const PRIVATE_SUFFIXES: [&str; 6] = [
    "localhost",
    "local",
    "localdomain",
    "internal",
    "lan",
    "home.arpa",
];

fn public_host(authority: &str) -> bool {
    let Ok((host, _port)) = split_endpoint(authority) else {
        return false;
    };
    if authority.starts_with('[') {
        return host.parse::<Ipv6Addr>().is_ok_and(|ip| !special_v6(ip));
    }
    // A bare IPv6 literal is not valid in a URL authority.
    if host.contains(':') {
        return false;
    }
    if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return host
            .parse::<Ipv4Addr>()
            .is_ok_and(|ip| ip.to_string() == host && !special_v4(ip));
    }
    Domain::parse(host).is_ok_and(|name| public_name(name.as_str()))
}

fn public_name(name: &str) -> bool {
    name.contains('.')
        && !PRIVATE_SUFFIXES.iter().any(|&suffix| {
            name == suffix
                || name
                    .strip_suffix(suffix)
                    .is_some_and(|head| head.ends_with('.'))
        })
}

/// Not a public unicast address: this network (`0/8`), RFC 1918, loopback, CGNAT
/// (`100.64/10`), link-local, IETF protocol assignments (`192.0.0/24`), documentation,
/// benchmarking (`198.18/15`), multicast, reserved and broadcast (`224/3`).
fn special_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || a == 127
        || a >= 224
        || (a == 100 && b & 0xc0 == 64)
        || (a == 169 && b == 254)
        || (a == 172 && b & 0xf0 == 16)
        || (a == 192 && b == 168)
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && b & 0xfe == 18)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
}

/// Not a public unicast address, or one that embeds an IPv4 address: loopback, unspecified,
/// multicast, IPv4-mapped and IPv4-compatible (`::/96`), NAT64 (`64:ff9b::/32` prefix), 6to4
/// (`2002::/16`), Teredo (`2001::/32`), documentation (`2001:db8::/32`), unique-local
/// (`fc00::/7`), link-local and site-local (`fe80::/10`, `fec0::/10`).
fn special_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.to_ipv4().is_some()
        || (s[0] == 0x64 && s[1] == 0xff9b)
        || s[0] == 0x2002
        || (s[0] == 0x2001 && (s[1] == 0 || s[1] == 0x0db8))
        || s[0] & 0xfe00 == 0xfc00
        || s[0] & 0xffc0 == 0xfe80
        || s[0] & 0xffc0 == 0xfec0
}

/// A plain `local@domain` recipient: no whitespace, control characters, angle brackets, quotes,
/// commas or semicolons (those would add recipients or headers), exactly one `@`.
pub(super) fn recipient_ok(address: &str) -> bool {
    let mut parts = address.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && address.len() <= 254
        && !address
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "<>\",;()\\".contains(c))
}

/// The scheme and host of `endpoint`, for `Debug`. Userinfo, path, query and fragment are cut
/// off, because a provider token can ride in any of them, and `MailTransport` can be built without
/// [`endpoint_ok`]. A cut is marked with `/[redacted]`.
pub(super) fn redacted_origin(endpoint: &str) -> String {
    let (scheme, rest) = endpoint.split_once("://").unwrap_or(("", endpoint));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let cut = if host.len() < rest.len() {
        "/[redacted]"
    } else {
        ""
    };
    format!("{scheme}://{host}{cut}")
}
