//! Attach, detach and make-primary, over the admin port. Every check runs before the store is
//! written, and the caches are cleared after every write attempt.

use crate::domain::Domain;
use crate::ops::admin::{DomainInsert, DomainSet, TenantAdmin};
use crate::registry::TenantRegistry;
use crate::tenant::TenantId;

use super::{DomainCache, DomainRules, UrlError};

/// Whether an attach wrote anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainChange {
    /// The store changed.
    Changed,
    /// It already was so.
    Unchanged,
}

/// Domain management for one admin port. Cheap to make for each use.
///
/// Give it the caches the running application uses ([`with_registry`](Self::with_registry) with
/// `InitializeTenancy::registry`, [`with_cache`](Self::with_cache) with the redirect middleware's),
/// so a change in this process applies at once.
pub struct DomainManager<'a> {
    admin: &'a dyn TenantAdmin,
    rules: DomainRules,
    registry: Option<TenantRegistry>,
    cache: Option<DomainCache>,
}

impl<'a> DomainManager<'a> {
    /// A manager over `admin`. The admin's own central domains are refused whatever `rules` says.
    pub fn new(admin: &'a dyn TenantAdmin, rules: DomainRules) -> Self {
        Self {
            admin,
            rules,
            registry: None,
            cache: None,
        }
    }

    /// Clears this tenant registry after a change.
    #[must_use]
    pub fn with_registry(mut self, registry: TenantRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    /// Clears this domain cache after a change.
    #[must_use]
    pub fn with_cache(mut self, cache: DomainCache) -> Self {
        self.cache = Some(cache);
        self
    }

    /// The tenant's domains.
    ///
    /// # Errors
    ///
    /// [`UrlError::InvalidTenant`], [`UrlError::UnknownTenant`] or the store's error.
    pub async fn list(&self, id: &str) -> Result<DomainSet, UrlError> {
        let id = tenant_id(id)?;
        self.existing(&id).await
    }

    /// Gives `domain` to the tenant.
    ///
    /// # Errors
    ///
    /// As [`list`](Self::list), and [`UrlError::InvalidDomain`], [`UrlError::CentralDomain`],
    /// [`UrlError::Reserved`] or [`UrlError::Taken`]. A refusal writes nothing.
    pub async fn attach(&self, id: &str, domain: &str) -> Result<DomainChange, UrlError> {
        let id = tenant_id(id)?;
        let domain = Domain::parse(domain)?;
        if self.admin.is_central_domain(&domain) {
            return Err(UrlError::CentralDomain);
        }
        self.rules.check(&id, &domain)?;
        self.existing(&id).await?;
        let outcome = self.admin.insert_domain(&id, &domain).await;
        self.clear(&id, &domain).await;
        match outcome? {
            DomainInsert::Added => Ok(DomainChange::Changed),
            DomainInsert::AlreadyOwn => Ok(DomainChange::Unchanged),
            DomainInsert::Taken => Err(UrlError::Taken),
        }
    }

    /// Removes `domain` from the tenant. Removing the primary domain leaves none.
    ///
    /// # Errors
    ///
    /// As [`list`](Self::list), and [`UrlError::NotAttached`] when it is not this tenant's.
    pub async fn detach(&self, id: &str, domain: &str) -> Result<(), UrlError> {
        let id = tenant_id(id)?;
        let domain = Domain::parse(domain)?;
        self.existing(&id).await?;
        let outcome = self.admin.delete_domain(&id, &domain).await;
        self.clear(&id, &domain).await;
        if outcome? {
            Ok(())
        } else {
            Err(UrlError::NotAttached)
        }
    }

    /// Makes an attached domain the tenant's primary one.
    ///
    /// # Errors
    ///
    /// As [`attach`](Self::attach), and [`UrlError::NotAttached`].
    pub async fn make_primary(&self, id: &str, domain: &str) -> Result<(), UrlError> {
        let id = tenant_id(id)?;
        let domain = Domain::parse(domain)?;
        if self.admin.is_central_domain(&domain) {
            return Err(UrlError::CentralDomain);
        }
        self.rules.check(&id, &domain)?;
        self.existing(&id).await?;
        let outcome = self.admin.set_primary_domain(&id, &domain).await;
        self.clear(&id, &domain).await;
        if outcome? {
            Ok(())
        } else {
            Err(UrlError::NotAttached)
        }
    }

    async fn existing(&self, id: &TenantId) -> Result<DomainSet, UrlError> {
        self.admin
            .tenant_domains(id)
            .await?
            .ok_or(UrlError::UnknownTenant)
    }

    async fn clear(&self, id: &TenantId, domain: &Domain) {
        if let Some(registry) = &self.registry {
            registry.forget_host(domain.as_str()).await;
            registry.invalidate_tenant(id);
        }
        if let Some(cache) = &self.cache {
            cache.forget(id).await;
        }
    }
}

fn tenant_id(id: &str) -> Result<TenantId, UrlError> {
    TenantId::new(id).map_err(|_| UrlError::InvalidTenant)
}

#[cfg(all(test, feature = "laravel"))]
#[path = "manage_tests.rs"]
mod tests;
