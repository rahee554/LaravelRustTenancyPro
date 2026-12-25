//! Where the browser is sent: always a path on the tenant's own address.

use laravel::Error;

use crate::domain::Domain;
use crate::impersonation::valid_redirect;

/// Where the ready routes are, below the tenant's address.
pub(crate) const PREFIX: &str = "/tenancy";

/// Whether `path` stays on the tenant it is used on: a path on this host ([`valid_redirect`]) with
/// no `.` or `..` part, also not an encoded one. With the path resolver, `/../globex` would leave
/// `/acme` for another tenant.
pub(crate) fn same_tenant_path(path: &str) -> bool {
    let route = path.split(['?', '#']).next().unwrap_or_default();
    let plain = route
        .to_ascii_lowercase()
        .replace("%2e", ".")
        .replace("%2f", "/")
        .replace("%5c", "/");
    valid_redirect(path) && !plain.split('/').any(|part| part == "." || part == "..")
}

/// The stored path `redirect`, below `base` (empty, or `/acme` with the path resolver). `None` when
/// the result is not a path on this tenant.
pub(crate) fn below(base: &str, redirect: &str) -> Option<String> {
    let path = if redirect == "/" && !base.is_empty() {
        base.to_owned()
    } else {
        format!("{base}{redirect}")
    };
    (same_tenant_path(redirect) && same_tenant_path(&path)).then_some(path)
}

/// What stands in front of the ready routes in `path`: `/acme` in `/acme/tenancy/leave`.
pub(crate) fn base_of(path: &str) -> &str {
    path.rfind(PREFIX).map_or("", |at| &path[..at])
}

/// Checks a tenant address such as `https://acme.example.com` or, with the path resolver,
/// `https://example.com/acme`, and returns it without a slash at the end.
pub(crate) fn tenant_address(address: &str) -> laravel::Result<&str> {
    let address = address.trim_end_matches('/');
    let rest = address
        .strip_prefix("https://")
        .or_else(|| address.strip_prefix("http://"));
    let valid = rest.is_some_and(|rest| {
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        Domain::parse(host).is_ok()
            && (path.is_empty() || (same_tenant_path(path) && !path.contains(['?', '#'])))
    });
    if valid {
        Ok(address)
    } else {
        Err(Error::msg(
            "the address of the tenant must look like `https://acme.example.com` or `https://example.com/acme`",
        ))
    }
}
