//! The settings of the path and subdomain strategies, for [`build_with`](super::build_with).

use super::reserved::ReservedNames;
use crate::domain::{CentralDomains, Domain};

/// What [`build_with`](super::build_with) needs beyond the strategy itself. The default has no
/// base domain, so the subdomain strategy refuses every request, and reserves
/// [`DEFAULT_RESERVED_NAMES`](super::DEFAULT_RESERVED_NAMES).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResolverOptions {
    /// The domains below which one label names a tenant. Read only by the subdomain strategy.
    pub base_domains: Vec<Domain>,
    /// The names that never become a tenant. Read by the path and subdomain strategies.
    pub reserved_names: ReservedNames,
    /// The application's central domains. The subdomain strategy reserves the label of each one
    /// that sits directly below a base domain, so `central.example.com` is never a tenant.
    pub central_domains: CentralDomains,
}

impl ResolverOptions {
    /// Reads the comma-separated settings `TENANCY_PRO_BASE_DOMAINS` and
    /// `TENANCY_PRO_RESERVED_NAMES`. `replace` is `TENANCY_PRO_RESERVED_NAMES_REPLACE`: the list
    /// then replaces the default names instead of adding to them. An invalid entry is an error
    /// that names the setting, never an entry that is skipped.
    pub fn from_lists(base_domains: &str, reserved: &str, replace: bool) -> Result<Self, String> {
        let base_domains = entries(base_domains)
            .map(Domain::parse)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("TENANCY_PRO_BASE_DOMAINS: {err}"))?;
        let is_label = |name: &str| {
            name.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        if !entries(reserved).all(is_label) {
            return Err(
                "TENANCY_PRO_RESERVED_NAMES: each name may hold only letters, digits, `-` and `_`"
                    .to_owned(),
            );
        }
        let names = if replace {
            ReservedNames::only(entries(reserved))
        } else {
            ReservedNames::default().and(entries(reserved))
        };
        Ok(Self {
            base_domains,
            reserved_names: names,
            central_domains: CentralDomains::default(),
        })
    }

    /// The reserved names of the subdomain strategy: [`reserved_names`](Self::reserved_names) and
    /// the label of each central domain directly below a base domain.
    pub(super) fn subdomain_reserved_names(&self) -> ReservedNames {
        let central = self.central_domains.iter().filter_map(|domain| {
            let (label, parent) = domain.as_str().split_once('.')?;
            let under_base = self.base_domains.iter().any(|base| base.as_str() == parent);
            under_base.then_some(label)
        });
        self.reserved_names.clone().and(central)
    }
}

/// The non-empty entries of a comma-separated setting, without surrounding spaces.
fn entries(list: &str) -> impl Iterator<Item = &str> {
    list.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
}
