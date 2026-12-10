use std::collections::BTreeSet;

use super::error::DomainError;

use super::value::Domain;

/// The set of central (non-tenant) domains.
///
/// Matching is exact on the normalized form: listing `example.com` does not make
/// `www.example.com` central. There are no wildcards. A host that does not parse is never
/// central; callers must parse first and treat a parse error as an unknown host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CentralDomains {
    domains: BTreeSet<Domain>,
}

impl CentralDomains {
    /// Normalizes every configured central domain. The first invalid entry is returned as an
    /// error, so a bad configuration is refused instead of silently ignored.
    pub fn parse<I, S>(domains: I) -> Result<Self, DomainError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        domains
            .into_iter()
            .map(|d| Domain::parse(d.as_ref()))
            .collect()
    }

    /// Whether `domain` is one of the central domains (exact match).
    pub fn is_central(&self, domain: &Domain) -> bool {
        self.domains.contains(domain)
    }

    /// Number of distinct central domains.
    pub fn len(&self) -> usize {
        self.domains.len()
    }

    /// Whether no central domain is configured.
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    /// The central domains, in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = &Domain> {
        self.domains.iter()
    }
}

impl FromIterator<Domain> for CentralDomains {
    fn from_iter<T: IntoIterator<Item = Domain>>(iter: T) -> Self {
        Self {
            domains: iter.into_iter().collect(),
        }
    }
}
