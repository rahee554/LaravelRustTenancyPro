use super::*;
use crate::domain::CentralDomains;
use crate::urls::test_admin::{CENTRAL, FakeAdmin};

fn manager(admin: &FakeAdmin) -> DomainManager<'_> {
    let central = CentralDomains::parse(["landlord.test"]).expect("valid");
    DomainManager::new(admin, DomainRules::new(central, Vec::new()))
}

#[laravel::test]
async fn a_central_domain_is_never_attached() {
    let admin = FakeAdmin::two_tenants();
    let before = admin.set("acme");
    // The admin port's central domain and the rules' one, in several spellings.
    for domain in [
        CENTRAL,
        "Central.TEST.",
        "central.test:443",
        "landlord.test",
    ] {
        assert_eq!(
            manager(&admin).attach("acme", domain).await,
            Err(UrlError::CentralDomain),
            "{domain}"
        );
        assert_eq!(
            manager(&admin).make_primary("acme", domain).await,
            Err(UrlError::CentralDomain),
            "{domain}"
        );
    }
    assert_eq!(admin.set("acme"), before);
}

#[laravel::test]
async fn a_tenant_cannot_take_or_remove_another_tenants_domain() {
    let admin = FakeAdmin::two_tenants();
    let acme = admin.set("acme");
    let domains = manager(&admin);
    for domain in ["shop.acme.test", "SHOP.acme.test.", "www.acme.test"] {
        assert_eq!(
            domains.attach("globex", domain).await,
            Err(UrlError::Taken),
            "{domain}"
        );
        assert_eq!(
            domains.detach("globex", domain).await,
            Err(UrlError::NotAttached)
        );
        assert_eq!(
            domains.make_primary("globex", domain).await,
            Err(UrlError::NotAttached)
        );
    }
    assert_eq!(admin.set("acme"), acme);
}

#[laravel::test]
async fn unknown_and_invalid_tenants_and_domains_are_refused() {
    let admin = FakeAdmin::two_tenants();
    let domains = manager(&admin);
    assert_eq!(
        domains.attach("nobody", "new.test").await,
        Err(UrlError::UnknownTenant)
    );
    assert_eq!(
        domains.attach("Bad.Id", "new.test").await,
        Err(UrlError::InvalidTenant)
    );
    for domain in ["", "*.acme.test", "a.test/x", "u@a.test", "127.0.0.1"] {
        assert!(
            matches!(
                domains.attach("acme", domain).await,
                Err(UrlError::InvalidDomain(_))
            ),
            "{domain}"
        );
    }
}

#[laravel::test]
async fn attach_make_primary_and_detach_round_trip() {
    let admin = FakeAdmin::two_tenants();
    let domains = manager(&admin);
    assert_eq!(
        domains.attach("globex", "New.Globex.test").await,
        Ok(DomainChange::Changed)
    );
    assert_eq!(
        domains.attach("globex", "new.globex.test").await,
        Ok(DomainChange::Unchanged)
    );
    domains
        .make_primary("globex", "new.globex.test")
        .await
        .expect("attached");
    let set = domains.list("globex").await.expect("known");
    assert_eq!(set.primary.as_deref(), Some("new.globex.test"));
    domains
        .detach("globex", "new.globex.test")
        .await
        .expect("attached");
    let set = domains.list("globex").await.expect("known");
    assert_eq!(set.primary, None);
    assert_eq!(set.all, ["globex.test"]);
}

#[laravel::test]
async fn every_change_clears_both_caches() {
    let admin = FakeAdmin::two_tenants();
    let registry = TenantRegistry::default();
    let cache = DomainCache::default();
    let id = TenantId::new("globex").expect("valid");
    let domains = manager(&admin)
        .with_registry(registry.clone())
        .with_cache(cache.clone());
    let cached = async || {
        let loaded = cache
            .get_or_load(&id, || admin.tenant_domains(&id))
            .await
            .expect("fake");
        loaded.expect("known").all.len()
    };
    // The host is unknown, and remembered as unknown.
    let miss = registry
        .lookup("new.test", |_| async { Ok::<_, UrlError>(None) })
        .await;
    assert!(miss.is_err());
    assert_eq!(cached().await, 1);

    domains.attach("globex", "new.test").await.expect("attach");
    assert_eq!(cached().await, 2);
    let found = registry
        .lookup("new.test", |_| async {
            Ok::<_, UrlError>(Some(crate::pool::tests::tenant("globex")))
        })
        .await;
    assert!(found.is_ok(), "the negative entry was dropped");

    domains.detach("globex", "new.test").await.expect("detach");
    assert_eq!(cached().await, 1);
    let gone = registry
        .lookup("new.test", |_| async { Ok::<_, UrlError>(None) })
        .await;
    assert!(gone.is_err(), "the positive entry was dropped");
}
