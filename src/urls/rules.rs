//! The framework-free decisions: which domains a tenant may have, which host its links use, and
//! whether a request is redirected.

use std::fmt;

use crate::backend::BackendError;
use crate::domain::{CentralDomains, Domain, DomainError};
use crate::ops::admin::DomainSet;
use crate::tenant::TenantId;

/// Why a domain was refused or a URL could not be built. Messages carry no input.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UrlError {
    /// The tenant id is not valid.
    InvalidTenant,
    /// There is no such tenant.
    UnknownTenant,
    /// No tenant is in scope.
    NoTenant,
    /// The domain is not a host name.
    InvalidDomain(DomainError),
    /// A central domain, a base domain or the `APP_URL` host.
    CentralDomain,
    /// A subdomain that the subdomain strategy would give another tenant.
    Reserved,
    /// Another tenant has the domain.
    Taken,
    /// The domain is not one of this tenant's.
    NotAttached,
    /// The tenant has no domain and no base domain is configured.
    NoDomain,
    /// The tenant has several domains and none is primary.
    NoPrimary,
    /// A stored domain is not usable (not a host name, central or reserved).
    UnusableDomain,
    /// The path is not a path on the tenant's host.
    BadPath,
    /// The framework built the signed URL on a host that is not the tenant's.
    NotSignable,
    /// The store failed.
    Backend(BackendError),
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::InvalidTenant => "invalid tenant id",
            Self::UnknownTenant => "there is no such tenant",
            Self::NoTenant => "no tenant in scope",
            Self::InvalidDomain(e) => return write!(f, "invalid domain: {e}"),
            Self::CentralDomain => "refusing: a central domain can never be a tenant's",
            Self::Reserved => "refusing: the domain is another tenant's subdomain",
            Self::Taken => "refusing: another tenant has this domain",
            Self::NotAttached => "the domain is not attached to this tenant",
            Self::NoDomain => "the tenant has no domain and no base domain is configured",
            Self::NoPrimary => "the tenant has several domains: make one of them primary",
            Self::UnusableDomain => "a stored domain of this tenant cannot be used",
            Self::BadPath => "not a path on the tenant's host",
            Self::NotSignable => {
                "the framework signs for the current host or a domain route only, \
                 and this URL is not on the tenant's host"
            }
            Self::Backend(e) => return write!(f, "{e}"),
        };
        f.write_str(text)
    }
}

impl std::error::Error for UrlError {}

impl From<BackendError> for UrlError {
    fn from(err: BackendError) -> Self {
        Self::Backend(err)
    }
}

impl From<DomainError> for UrlError {
    fn from(err: DomainError) -> Self {
        Self::InvalidDomain(err)
    }
}

/// The parts of `APP_URL` that tenant URLs take over. An unusable value gives the defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppUrl {
    /// Whether the scheme is `https`.
    pub https: bool,
    /// The host, when it is a host name.
    pub host: Option<Domain>,
    /// An explicit port.
    pub port: Option<u16>,
}

impl AppUrl {
    /// Reads `scheme://host[:port][/path]`.
    pub fn parse(url: &str) -> Self {
        let Some((scheme, rest)) = url.split_once("://") else {
            return Self::default();
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let port = authority
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse::<u16>().ok());
        Self {
            https: scheme.eq_ignore_ascii_case("https"),
            host: Domain::parse(authority).ok(),
            port,
        }
    }

    /// `scheme://host[:port]` for a tenant's `host`. The port is `APP_URL`'s, and only for the
    /// same scheme; the scheme's default port is left out.
    pub fn origin(&self, host: &Domain, https: bool) -> String {
        let (scheme, default) = if https { ("https", 443) } else { ("http", 80) };
        match self.port {
            Some(port) if self.https == https && port != default => {
                format!("{scheme}://{host}:{port}")
            }
            _ => format!("{scheme}://{host}"),
        }
    }
}

/// What the redirect decision reads from a request. None of it is ever used as the target host.
#[derive(Debug, Clone, Copy)]
pub struct RedirectRequest<'a> {
    /// The method, such as `GET`.
    pub method: &'a str,
    /// The request host, only compared with the tenant's stored domains.
    pub host: &'a str,
    /// Whether the request came over HTTPS.
    pub https: bool,
    /// The raw path and query.
    pub path_and_query: &'a str,
}

/// What a tenant's domain may not be.
#[derive(Debug, Clone, Default)]
pub struct DomainRules {
    central: CentralDomains,
    base_domains: Vec<Domain>,
}

impl DomainRules {
    /// `central` are the application's central domains. `base_domains` are those of the subdomain
    /// strategy (`TENANCY_PRO_BASE_DOMAINS`); leave it empty when you do not use it.
    pub fn new(central: CentralDomains, base_domains: Vec<Domain>) -> Self {
        Self {
            central,
            base_domains,
        }
    }

    /// Whether `tenant` may have `domain`.
    ///
    /// # Errors
    ///
    /// [`UrlError::CentralDomain`] for a central or base domain, [`UrlError::Reserved`] for a name
    /// under a base domain other than `<tenant>.<base>`.
    pub fn check(&self, tenant: &TenantId, domain: &Domain) -> Result<(), UrlError> {
        if self.central.is_central(domain) || self.base_domains.contains(domain) {
            return Err(UrlError::CentralDomain);
        }
        let labels: Vec<&str> = self
            .base_domains
            .iter()
            .filter_map(|base| {
                domain
                    .as_str()
                    .strip_suffix(base.as_str())?
                    .strip_suffix('.')
            })
            .collect();
        if labels.is_empty() || labels.contains(&tenant.as_str()) {
            Ok(())
        } else {
            Err(UrlError::Reserved)
        }
    }

    /// The tenant's primary domain, or `None` when it has none.
    ///
    /// # Errors
    ///
    /// [`UrlError::UnusableDomain`] when the stored value is not one of the tenant's domains or
    /// fails [`check`](Self::check).
    pub fn primary(&self, tenant: &TenantId, set: &DomainSet) -> Result<Option<Domain>, UrlError> {
        let Some(text) = &set.primary else {
            return Ok(None);
        };
        let domain = self.stored(tenant, text)?;
        if holds(set, &domain) {
            Ok(Some(domain))
        } else {
            Err(UrlError::UnusableDomain)
        }
    }

    /// The host the tenant's links use: the primary domain; else its only domain; else, with no
    /// domain at all, `<tenant>.<first base domain>`. Never a guess between several.
    ///
    /// # Errors
    ///
    /// [`UrlError::NoPrimary`], [`UrlError::NoDomain`] or [`UrlError::UnusableDomain`].
    pub fn url_host(&self, tenant: &TenantId, set: &DomainSet) -> Result<Domain, UrlError> {
        if let Some(primary) = self.primary(tenant, set)? {
            return Ok(primary);
        }
        match set.all.as_slice() {
            [only] => self.stored(tenant, only),
            [] => {
                let base = self.base_domains.first().ok_or(UrlError::NoDomain)?;
                self.stored(tenant, &format!("{tenant}.{base}"))
            }
            _ => Err(UrlError::NoPrimary),
        }
    }

    /// Every host that is the tenant's and usable, for matching.
    pub fn hosts(&self, tenant: &TenantId, set: &DomainSet) -> Vec<Domain> {
        set.all
            .iter()
            .filter_map(|text| self.stored(tenant, text).ok())
            .collect()
    }

    /// Where to send `request`, or `None` to serve it. Redirects only a `GET` or `HEAD` on one of
    /// the tenant's other stored domains, to its primary domain, keeping path and query as sent.
    /// The primary domain itself is never redirected, so there is no loop.
    pub fn redirect_location(
        &self,
        tenant: &TenantId,
        set: &DomainSet,
        app: &AppUrl,
        request: &RedirectRequest<'_>,
    ) -> Option<String> {
        if !matches!(request.method, "GET" | "HEAD") {
            return None;
        }
        // Visible characters after one `/`: anything else could change how the authority reads.
        let path = request.path_and_query;
        if !path.starts_with('/') || path.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
        // Parsed and checked: a central or reserved host is never redirected, even when stored.
        let host = self.stored(tenant, request.host).ok()?;
        let primary = self.primary(tenant, set).ok()??;
        if host == primary || !holds(set, &host) {
            return None;
        }
        let https = request.https || app.https;
        Some(format!("{}{path}", app.origin(&primary, https)))
    }

    /// A stored value as a domain the tenant may use.
    fn stored(&self, tenant: &TenantId, text: &str) -> Result<Domain, UrlError> {
        let domain = Domain::parse(text).map_err(|_| UrlError::UnusableDomain)?;
        self.check(tenant, &domain)
            .map_err(|_| UrlError::UnusableDomain)?;
        Ok(domain)
    }
}

fn holds(set: &DomainSet, domain: &Domain) -> bool {
    set.all
        .iter()
        .any(|text| Domain::parse(text).is_ok_and(|stored| stored == *domain))
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
