//! The migrate job over an application that builds each tenant's set from its stored modules.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use laravel::container::resolve;
use laravel_database::db::migrations::MigrationsInternals as _;

use super::super::super::modules::{app_with, catalog, id, set};
use super::super::super::world::{SHOP, World};
use super::super::*;
use super::{KEY, OTHER, ended};
use crate::ModuleMigrations;
use crate::backend::{BackendError, BoxFuture, TenancyBackend};
use crate::commands::TenantModuleStore;
use crate::domain::Domain;
use crate::module_rules::Change;
use crate::modules::TenantModules;
use crate::plan::Target;

/// An application backend as `TenancyModules` asks for one: each tenant's set is built from the
/// modules stored for it, and what was run is remembered.
#[derive(Default)]
struct Tracked(Mutex<BTreeMap<String, Vec<String>>>);

impl Tracked {
    fn ran(&self, tenant: &str) -> Vec<String> {
        let ran = self.0.lock().expect("the record");
        ran.get(tenant).cloned().unwrap_or_default()
    }
}

async fn expected(tenant: &str) -> Option<Vec<String>> {
    let store = resolve::<dyn TenantModuleStore>().await.ok()?;
    let migrations = resolve::<ModuleMigrations>().await.ok()?;
    let stored = store.stored(&id(tenant)).await.ok()??;
    let keys = stored.iter().map(String::as_str);
    let modules = TenantModules::from_selection(&catalog(), keys).ok()?;
    let set = migrations.for_tenant(&catalog(), &modules).ok()?;
    Some(
        set.by_name()
            .keys()
            .map(|name| (*name).to_owned())
            .collect(),
    )
}

impl TenancyBackend for Tracked {
    fn tenant_for_domain<'a>(
        &'a self,
        _: &'a Domain,
    ) -> BoxFuture<'a, Result<Option<String>, BackendError>> {
        Box::pin(async { Ok(None) })
    }

    fn tenant_ids(&self) -> BoxFuture<'_, Result<Vec<String>, BackendError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn expected_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        Box::pin(async move {
            let Target::Tenant(tenant) = target else {
                return Ok(Vec::new());
            };
            expected(tenant)
                .await
                .ok_or_else(|| BackendError::new("the set"))
        })
    }

    fn recorded_migrations<'a>(
        &'a self,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        Box::pin(async move {
            Ok(match target {
                Target::Tenant(tenant) => self.ran(tenant),
                Target::Central => Vec::new(),
            })
        })
    }

    fn pending_seeders<'a>(
        &'a self,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Vec<String>, BackendError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn apply_migrations<'a>(
        &'a self,
        target: &'a Target,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        if let Target::Tenant(tenant) = target {
            let mut ran = self.0.lock().expect("the record");
            ran.entry(tenant.clone())
                .or_default()
                .extend_from_slice(names);
        }
        Box::pin(async { Ok(()) })
    }
}

#[laravel::test]
async fn the_migrate_job_gives_a_tenant_without_the_module_none_of_its_migrations() {
    let scratch = Scratch::new();
    let secret = totp::new_secret().expect("a secret");
    let setup = scratch.migrated().await;
    setup
        .scope(async || add_operator("alice", AdminRole::Owner, &secret).await)
        .await;
    let world = World::new(&scratch.0, &[]);
    let backend = Arc::new(Tracked::default());
    let application = app_with(&scratch, &ON, &world, backend.clone());
    application.boot().await.expect("boots");
    application
        .scope(async || {
            for tenant in ["acme", "beta"] {
                let domain = format!("{tenant}.example.com");
                world
                    .tenant(tenant, tenant, "active", &[&domain], Some(&SHOP))
                    .await;
            }
            set("acme", Change::On("stock".into())).await;
        })
        .await;
    let site = Site {
        app: application,
        secret,
        scratch,
    };
    let cookie = site.sign_in().await;
    let token = site.token(&cookie).await;
    for (tenant, key) in [("acme", KEY), ("beta", OTHER)] {
        let url = format!("{BASE}/tenants/{tenant}/migrate");
        let form = [("csrf", token.as_str()), ("request", key), ("backup", "0")];
        let done = site.post(&url, &form, Some(&cookie)).await;
        assert_eq!(done.status().as_u16(), 303, "{}", done.text());
        let location = done.header("location").unwrap_or_default().to_owned();
        ended(&site, &cookie, &location).await;
    }
    let table = "create_tenants_table";
    let ran = |tenant| backend.ran(tenant).iter().any(|name| name.contains(table));
    assert!(ran("acme"));
    assert!(!ran("beta"), "{:?}", backend.ran("beta"));
}
