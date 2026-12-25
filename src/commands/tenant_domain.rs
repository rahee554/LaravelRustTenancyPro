//! Console commands `tenant:domain:list`, `tenant:domain:attach`, `tenant:domain:detach` and
//! `tenant:domain:primary`, over [`DomainManager`].
//!
//! All need the registered [`TenantAdmin`]; without one a command fails and writes nothing.
//! Besides the admin's central domains, the `APP_URL` host and `TENANCY_PRO_BASE_DOMAINS` are
//! refused, and so is another tenant's subdomain of a base domain.
//!
//! A command runs in its own process, so it cannot clear a web server's caches. It says so.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use crate::config::TenancyConfig;
use crate::domain::{CentralDomains, Domain};
use crate::ops::admin::TenantAdmin;
use crate::urls::{AppUrl, DomainChange, DomainManager, DomainRules, UrlError};

const STALE: &str = "Running servers see this when their tenant cache entries expire, or at once \
                     when the application changes domains through DomainManager with its caches.";

fn failure(err: UrlError) -> laravel::Error {
    laravel::Error::msg(err.to_string())
}

/// The rules of the running application's configuration.
fn rules() -> laravel::Result<DomainRules> {
    rules_with([])
}

/// [`rules`], refusing these central domains too. The admin console adds its own.
pub(crate) fn rules_with(more: impl IntoIterator<Item = Domain>) -> laravel::Result<DomainRules> {
    let config = laravel::config();
    let base = match config.get::<TenancyConfig>() {
        Some(tenancy) => {
            let options = tenancy.resolver_options().map_err(laravel::Error::msg)?;
            options.base_domains
        }
        None => Vec::new(),
    };
    let central: CentralDomains = AppUrl::parse(&config.app.url)
        .host
        .into_iter()
        .chain(more)
        .collect();
    Ok(DomainRules::new(central, base))
}

/// List a tenant's domains. Read only.
#[derive(clap::Parser)]
#[command(name = "tenant:domain:list")]
struct DomainList {
    /// The tenant id.
    id: String,
}

#[laravel::console::command]
impl DomainList {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let domains = DomainManager::new(&*admin, rules()?);
        let set = domains.list(&self.id).await.map_err(failure)?;
        if set.all.is_empty() {
            console.line("No domains.");
        }
        for domain in &set.all {
            if set.primary.as_ref() == Some(domain) {
                console.line(format!("{domain}\tprimary"));
            } else {
                console.line(domain.clone());
            }
        }
        Ok(())
    }
}

/// Give a custom domain to a tenant.
#[derive(clap::Parser)]
#[command(name = "tenant:domain:attach")]
struct DomainAttach {
    /// The tenant id.
    id: String,
    /// The host name, without scheme or path.
    domain: String,
}

#[laravel::console::command]
impl DomainAttach {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let domains = DomainManager::new(&*admin, rules()?);
        let change = domains
            .attach(&self.id, &self.domain)
            .await
            .map_err(failure)?;
        match change {
            DomainChange::Changed => {
                console.line(format!("Attached the domain to tenant {}.", self.id));
                console.line(STALE);
            }
            DomainChange::Unchanged => console.line("Already attached; nothing changed."),
        }
        Ok(())
    }
}

/// Take a domain away from a tenant.
#[derive(clap::Parser)]
#[command(name = "tenant:domain:detach")]
struct DomainDetach {
    /// The tenant id.
    id: String,
    /// The host name.
    domain: String,
}

#[laravel::console::command]
impl DomainDetach {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let domains = DomainManager::new(&*admin, rules()?);
        domains
            .detach(&self.id, &self.domain)
            .await
            .map_err(failure)?;
        console.line(format!("Detached the domain from tenant {}.", self.id));
        console.line(STALE);
        Ok(())
    }
}

/// Make an attached domain the tenant's primary domain.
#[derive(clap::Parser)]
#[command(name = "tenant:domain:primary")]
struct DomainPrimary {
    /// The tenant id.
    id: String,
    /// One of the tenant's domains.
    domain: String,
}

#[laravel::console::command]
impl DomainPrimary {
    async fn handle(
        self,
        admin: Inject<dyn TenantAdmin>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let domains = DomainManager::new(&*admin, rules()?);
        domains
            .make_primary(&self.id, &self.domain)
            .await
            .map_err(failure)?;
        console.line(format!("Set the primary domain of tenant {}.", self.id));
        console.line(STALE);
        Ok(())
    }
}

/// Registers the four domain commands.
pub fn register(app: &mut Registrar) {
    app.commands()
        .add::<DomainList>()
        .add::<DomainAttach>()
        .add::<DomainDetach>()
        .add::<DomainPrimary>();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use laravel::testing::MakesConsoleRequests;

    use super::*;
    use crate::urls::test_admin::{CENTRAL, FakeAdmin};

    fn app(admin: Arc<FakeAdmin>) -> laravel::Application {
        laravel::Application::configure()
            .replace_env(laravel::config::Env::default())
            .with_services(move |app: &mut Registrar| {
                register(app);
                app.instance_as::<dyn TenantAdmin>(admin.clone());
            })
            .create()
    }

    #[laravel::test]
    async fn the_domain_commands_attach_list_make_primary_and_detach() {
        let admin = Arc::new(FakeAdmin::two_tenants());
        let app = app(admin.clone());
        app.command("tenant:domain:attach globex new.globex.test")
            .await
            .assert_successful();
        app.command("tenant:domain:primary globex new.globex.test")
            .await
            .assert_successful();
        app.command("tenant:domain:list globex")
            .await
            .assert_successful()
            .assert_output_contains("primary");
        app.command("tenant:domain:detach globex new.globex.test")
            .await
            .assert_successful();
        let set = admin.set("globex").expect("tenant");
        assert_eq!(set.all, ["globex.test"]);
    }

    #[laravel::test]
    async fn refused_domain_commands_fail_and_write_nothing() {
        let admin = Arc::new(FakeAdmin::two_tenants());
        let app = app(admin.clone());
        let before = (admin.set("acme"), admin.set("globex"));
        for command in [
            format!("tenant:domain:attach acme {CENTRAL}"),
            // The `APP_URL` host.
            "tenant:domain:attach acme localhost".to_owned(),
            "tenant:domain:attach globex shop.acme.test".to_owned(),
            "tenant:domain:detach globex shop.acme.test".to_owned(),
            "tenant:domain:primary globex shop.acme.test".to_owned(),
        ] {
            app.command(&command).await.assert_failed();
        }
        assert_eq!((admin.set("acme"), admin.set("globex")), before);
    }
}
