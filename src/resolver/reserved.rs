//! Names that the path and subdomain strategies never turn into a tenant.

use std::collections::BTreeSet;

/// The names reserved when the application does not set its own list. They are the usual hosts and
/// first path segments of an application's own pages and services.
pub const DEFAULT_RESERVED_NAMES: &[&str] = &[
    "admin",
    "api",
    "app",
    "assets",
    "auth",
    "autodiscover",
    "cdn",
    "ftp",
    "login",
    "mail",
    "mta-sts",
    "ns1",
    "ns2",
    "smtp",
    "static",
    "status",
    "tenancy-pro",
    "webmail",
    "wpad",
    "www",
];

/// The first path segment of the Admin Console (`admin_console::routes::PREFIX`). A path strategy
/// refuses it even when an application replaced the list above.
pub(super) const CONSOLE: &str = "tenancy-pro";

/// A set of reserved names, compared without regard to ASCII case. [`Default`] is
/// [`DEFAULT_RESERVED_NAMES`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedNames(BTreeSet<String>);

impl Default for ReservedNames {
    fn default() -> Self {
        Self::only(DEFAULT_RESERVED_NAMES)
    }
}

impl ReservedNames {
    /// Reserves exactly `names`, without the defaults. An empty list reserves nothing.
    pub fn only<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self(BTreeSet::new()).and(names)
    }

    /// Reserves `names` as well as the names already in the set.
    #[must_use]
    pub fn and<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.0.extend(
            names
                .into_iter()
                .map(|name| name.as_ref().to_ascii_lowercase()),
        );
        self
    }

    /// Whether `name` is reserved, in any ASCII case.
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains(&name.to_ascii_lowercase())
    }
}

/// Whether `name` is in [`DEFAULT_RESERVED_NAMES`], in any ASCII case.
pub(super) fn is_default_reserved(name: &str) -> bool {
    DEFAULT_RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(name))
}
