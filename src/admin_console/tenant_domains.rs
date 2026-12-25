//! The rules a tenant's domain must pass here: those of `tenant:domain:*`, and never a central
//! domain of the console or the console's own host, which would close the console.

use super::start::Switch;
use super::tenant_port::TenantPort;
use crate::commands::tenant_domain::rules_with;
use crate::domain::Domain;
use crate::optional::optional;
use crate::registry::TenantRegistry;
use crate::tenant::TenantId;
use crate::urls::{DomainManager, DomainRules, UrlError};

pub(crate) async fn rules() -> laravel::Result<DomainRules> {
    let switch = laravel::resolve::<Switch>().await?;
    let Some(armed) = switch.0.get() else {
        return Err(laravel::Error::msg("the admin console is off"));
    };
    let host = Domain::parse(&armed.mount.host).ok();
    rules_with(armed.central.iter().cloned().chain(host))
}

/// Changes domains through `port` and clears this process's cache of tenants, if there is one.
pub(crate) async fn manager(port: &TenantPort) -> laravel::Result<DomainManager<'_>> {
    let manager = DomainManager::new(port.admin(), rules().await?);
    Ok(match optional::<TenantRegistry>().await? {
        Some(registry) => manager.with_registry((*registry).clone()),
        None => manager,
    })
}

/// Clears `domain` of the tenant from this process's cache, after its removal is stored. A failure
/// only leaves the entry until it expires, as in every other process.
pub(crate) async fn forget(id: &TenantId, domain: &str) {
    if let Ok(Some(registry)) = optional::<TenantRegistry>().await {
        registry.forget_host(domain).await;
        registry.invalidate_tenant(id);
    }
}

/// Why a domain was refused, for the operator. A failure of the store is not repeated: its text
/// is not the console's own and could name a server or a login.
pub(crate) fn words(error: &UrlError) -> String {
    match error {
        UrlError::InvalidDomain(why) => format!("This is not a host name: {why}."),
        UrlError::CentralDomain => {
            "This is one of the application's own domains. A tenant cannot have it.".to_owned()
        }
        UrlError::Reserved => {
            "This address belongs to the tenant with that id. Choose another.".to_owned()
        }
        UrlError::Taken => "Another tenant has this domain.".to_owned(),
        UrlError::NotAttached => "The tenant does not have this domain.".to_owned(),
        UrlError::UnknownTenant => "There is no tenant with this id.".to_owned(),
        UrlError::Backend(_) => "The change could not be stored. The reason is not shown, because \
                                 it may hold connection details."
            .to_owned(),
        other => format!("This cannot be used: {other}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendError;

    #[test]
    fn a_failure_of_the_store_is_not_repeated() {
        let error = UrlError::Backend(BackendError::new("mysql://root:hunter2@db refused hunter2"));
        let shown = words(&error);
        assert!(
            !shown.contains("hunter2") && !shown.contains("db "),
            "{shown}"
        );
    }
}
