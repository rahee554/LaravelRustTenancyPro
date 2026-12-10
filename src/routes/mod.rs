//! Per-tenant API surface: which routes answer on which hosts.
//!
//! Every route group is one of three scopes, each enforced by a helper in `groups`:
//!
//! - **tenant-only** ([`tenant_only`]): runs behind the tenancy middleware. A central host has no
//!   tenant, so the request is refused with 404 before the handler runs.
//! - **central-only** ([`central_only`]): registered inside `domain(<central host>)` for each
//!   central domain. On a tenant host no such route matches, so the router answers 404
//!   (ADR-0004 section 9, ISOLATION.md rule 7).
//! - **universal** ([`universal_no_data`], [`universal_split`]): answers on every host and must
//!   state its tenancy rule ([`UniversalRule`]) with a [`UniversalMarker`].
//!
//! [`HostKind`] classifies a request host. The helpers are the only way these rules are applied,
//! so the tests exercise the same code paths the application runs.

use crate::domain::{CentralDomains, Domain};

mod marker;
pub use marker::{MarkerError, UniversalMarker};

#[cfg(feature = "laravel")]
mod groups;
#[cfg(feature = "laravel")]
mod guards;
#[cfg(feature = "laravel")]
pub use groups::{RouteGroupError, central_only, tenant_only, universal_no_data, universal_split};

#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "laravel"))]
mod tests_http;

/// The kind of host a request arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    /// One of the configured central domains (exact match).
    Central,
    /// Any other host, including a host that does not parse. It is never treated as central.
    Other,
}

impl HostKind {
    /// Classifies `host`. A host that does not parse is [`HostKind::Other`], never central.
    pub fn of(central: &CentralDomains, host: &str) -> Self {
        match Domain::parse(host) {
            Ok(domain) if central.is_central(&domain) => Self::Central,
            _ => Self::Other,
        }
    }
}

/// The tenancy rule a universal route group states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UniversalRule {
    /// One handler on every host. It runs without the tenancy middleware, so it must read and
    /// write no tenant data and no central data (a landing page, a status page).
    NoData,
    /// The same paths with two handlers: the central one on central hosts and the tenant one,
    /// behind the tenancy middleware, on every other host.
    HostSplit,
}
