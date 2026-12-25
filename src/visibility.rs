//! Route visibility: a route tagged with a module is hidden (404, not 403) from tenants that do
//! not have the module (`plan/DECISIONS.md` D-002).
//!
//! [`is_visible`] is the pure rule. With the `laravel` feature, [`ModuleGate`] applies it as
//! framework middleware.

use crate::modules::TenantModules;

/// Whether a route that belongs to `route_module` may be served to a tenant. Fails closed: when
/// the tenant's modules are unknown (`None`), nothing is visible.
pub fn is_visible(tenant: Option<&TenantModules>, route_module: &str) -> bool {
    tenant.is_some_and(|modules| modules.allows(route_module))
}

#[cfg(feature = "laravel")]
pub use gate::ModuleGate;

#[cfg(feature = "laravel")]
mod gate {
    use laravel::http::{Middleware, Next, Request, Response};

    use super::is_visible;
    use crate::commands::TenantModuleStore;
    use crate::middleware::TenantContext;
    use crate::module_store::modules_of;
    use crate::modules::{TenantModules, validate_key};
    use crate::optional::optional;

    /// Middleware for the routes of one module: 404 when the tenant lacks it, or when there is no
    /// tenant (fail closed). It reads the tenant's modules from the central database once for each
    /// request and leaves them in the request extensions as [`TenantModules`], for the handler and
    /// for gates inside this one. [`TenantModules`] that are there already are used as they are.
    /// When they cannot be read the request fails.
    ///
    /// ```ignore
    /// route.middleware(ModuleGate::new("pos")?).group(|route| { /* pos routes */ });
    /// ```
    #[derive(Debug, Clone)]
    pub struct ModuleGate {
        module: String,
    }

    impl ModuleGate {
        /// A gate for one module key. The key is validated with the catalog's key rule.
        pub fn new(module: impl Into<String>) -> Result<Self, crate::modules::ModuleError> {
            let module = module.into();
            validate_key(&module)?;
            Ok(Self { module })
        }
    }

    impl Middleware for ModuleGate {
        async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
            if request.extension::<TenantModules>().is_none() {
                let tenant = request.extension::<TenantContext>();
                let id = tenant.map(|context| context.tenant().id.clone());
                // Without registered modules no tenant has one: 404 below.
                if let Some(id) = id
                    && optional::<dyn TenantModuleStore>().await?.is_some()
                {
                    let modules = modules_of(&id).await?;
                    request.extensions_mut().insert(modules);
                }
            }
            if !is_visible(request.extension::<TenantModules>(), &self.module) {
                // 404, not 403: do not reveal that the module exists.
                return Err(laravel::abort(404));
            }
            Ok(next.run(request).await)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::{ModuleCatalog, ModuleSpec};

    fn catalog() -> ModuleCatalog {
        ModuleCatalog::new([
            ModuleSpec::new("inventory").unwrap(),
            ModuleSpec::new("serials")
                .unwrap()
                .requires("inventory")
                .unwrap(),
            ModuleSpec::new("clothing-sizes")
                .unwrap()
                .requires("inventory")
                .unwrap(),
        ])
        .unwrap()
    }

    #[test]
    fn hides_routes_of_modules_the_tenant_lacks() {
        let clothing = TenantModules::from_selection(&catalog(), ["clothing-sizes"]).unwrap();
        assert!(is_visible(Some(&clothing), "clothing-sizes"));
        assert!(
            is_visible(Some(&clothing), "inventory"),
            "dependency closure"
        );
        assert!(is_visible(Some(&clothing), "core"));
        assert!(!is_visible(Some(&clothing), "serials"));
        assert!(!is_visible(Some(&clothing), "not-in-catalog"));
    }

    #[test]
    fn unknown_tenant_modules_fail_closed() {
        assert!(!is_visible(None, "core"));
        assert!(!is_visible(None, "inventory"));
    }

    /// Boot-level: a real `laravel::Application`, real routes, real middleware, in-process requests.
    #[cfg(feature = "laravel")]
    mod boot {
        use super::*;
        use crate::visibility::ModuleGate;
        use laravel::http::{Middleware, Next, Request, Response};
        use laravel::testing::prelude::*;

        /// Stands in for tenant resolution: puts a fixed `TenantModules` in the request.
        struct SetModules(Option<TenantModules>);

        impl Middleware for SetModules {
            async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
                if let Some(modules) = &self.0 {
                    request.extensions_mut().insert(modules.clone());
                }
                Ok(next.run(request).await)
            }
        }

        fn app(modules: Option<TenantModules>) -> Application {
            Application::configure()
                .replace_env(laravel::config::Env::default())
                .with_routing(move |routing, _| {
                    routing.routes(move |route| {
                        route.middleware(SetModules(modules)).group(|route| {
                            route.get("/open", || async { "open" });
                            route
                                .middleware(ModuleGate::new("serials").unwrap())
                                .group(|route| {
                                    route.get("/serials", || async { "serials" });
                                });
                        });
                    });
                })
                .create()
        }

        // Holding the std lock across awaits is the point: it keeps the whole test serial.
        #[allow(clippy::await_holding_lock)]
        #[laravel::test]
        async fn route_of_a_missing_module_is_404_and_owned_module_is_served() {
            let _serial = crate::middleware::test_support::serial();
            let clothing = TenantModules::from_selection(&catalog(), ["clothing-sizes"]).unwrap();
            let electronics = TenantModules::from_selection(&catalog(), ["serials"]).unwrap();

            let a = app(Some(clothing));
            a.get("/open").await.assert_ok();
            a.get("/serials").await.assert_not_found();

            let b = app(Some(electronics));
            b.get("/serials").await.assert_ok().assert_see("serials");

            let c = app(None);
            c.get("/serials").await.assert_not_found();
        }
    }
}
