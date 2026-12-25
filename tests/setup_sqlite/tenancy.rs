//! The tenancy wiring of this application, written by `tenancy:install --engine=sqlite`.

use std::error::Error;
use std::sync::Arc;

use laravel::config::Env;
use laravel::container::Registrar;
use laravel::routing::Router;
use laravel_rust_tenancy_pro::config::TenancyConfig;
use laravel_rust_tenancy_pro::maintenance::{MaintenanceCache, SqlMaintenanceStore};
use laravel_rust_tenancy_pro::middleware::InitializeTenancy;
use laravel_rust_tenancy_pro::module_store::TenancyModules;
use laravel_rust_tenancy_pro::resolver::{TenantResolver, build_with};
use laravel_rust_tenancy_pro::routes::{central_only, tenant_only};
use laravel_rust_tenancy_pro::sqlite::SqliteDirectory;
use laravel_rust_tenancy_pro::{
    CORE, CentralDomains, ModuleCatalog, ModuleMigrations, ModuleSeeders, ModuleSpec,
    TenancyServiceProvider, TenantConnection, TenantFolders,
};

laravel::db::migrations!(pub fn core_migrations = "tests/fixtures/setup_core_migrations");
laravel::db::migrations!(pub fn inventory_migrations = "tests/fixtures/inventory_migrations");

const TENANT_HEADER: &str = "X-Tenant";

#[derive(Clone)]
pub struct Wiring {
    modules: TenancyModules,
    config: TenancyConfig,
    tenancy: TenantConnection,
    maintenance: MaintenanceCache,
    central_domains: Vec<String>,
}

impl Wiring {
    pub fn from_env(env: &Env) -> Result<Self, Box<dyn Error>> {
        let config = TenancyConfig::from_env(env);
        let problems = config.problems();
        if !problems.is_empty() {
            return Err(problems.join("; ").into());
        }

        let central_connection = env
            .get::<String>("DB_CONNECTION")
            .unwrap_or_else(|| "sqlite".to_owned());
        let central_domains: Vec<String> =
            env.get::<String>("CENTRAL_DOMAIN").into_iter().collect();

        // Each tenant has a folder in `storage/tenants`, with its database file and its backups.
        let base = env
            .get::<String>("APP_BASE_PATH")
            .unwrap_or_else(|| ".".to_owned());
        let folders = TenantFolders::of_application(&std::path::absolute(base)?);
        std::fs::create_dir_all(folders.base())?;
        let directory = SqliteDirectory::new(folders.base())?;

        let catalog = ModuleCatalog::new([ModuleSpec::new("inventory")?])?;
        let migrations = ModuleMigrations::new()
            .register(CORE, core_migrations)
            .register("inventory", inventory_migrations);
        let modules = TenancyModules::new(catalog, migrations, ModuleSeeders::new())
            .on(central_connection.clone())
            // The `tenant:*` commands: create, drop, domains, backups and the rest.
            .with_backend()
            // `tenant:create` refuses these as a tenant's domain.
            .with_central_domains(CentralDomains::parse(&central_domains)?);

        // `tenant:maintenance on` writes there; every request to a tenant reads it.
        let maintenance = SqlMaintenanceStore::new(central_connection);

        Ok(Self {
            modules,
            tenancy: TenantConnection::from_config(&config)?.with_sqlite_directory(directory),
            maintenance: MaintenanceCache::with_default_ttl(Arc::new(maintenance)),
            config,
            central_domains,
        })
    }

    /// The resolver named by `TENANCY_PRO_RESOLVER`, with its base domains and reserved names.
    pub fn resolver(&self) -> Box<dyn TenantResolver> {
        let kind = self.config.resolver_kind().expect("checked in from_env");
        let mut options = self.config.resolver_options().expect("checked in from_env");
        // `subdomain` then never reads a central host such as `central.example.com` as a tenant.
        options.central_domains = Self::central(&self.central_domains);
        build_with(kind, TENANT_HEADER, &[], &options)
    }

    /// The provider with HTTP tenancy.
    pub fn provider(&self) -> TenancyServiceProvider {
        let resolver = InitializeTenancy::from_config(
            self.resolver(),
            self.modules.backend(),
            self.modules.loader(),
            TENANT_HEADER,
            &self.config,
        )
        .with_maintenance(self.maintenance.clone());
        TenancyServiceProvider::new().with_http(resolver, self.tenancy.clone())
    }

    /// Ports the commands and the request path read from the container.
    pub fn register(&self, app: &mut Registrar) {
        self.modules.clone().register(app);
    }

    fn central(domains: &[String]) -> CentralDomains {
        CentralDomains::parse(domains).expect("CENTRAL_DOMAIN is a valid host")
    }

    /// Tenant routes, registered inside the provider's `web` group.
    pub fn web_routes(&self) -> impl FnOnce(&mut Router) + 'static {
        let tenancy = self.tenancy.clone();
        let domains = self.central_domains.clone();
        move |router: &mut Router| {
            tenant_only(router, &Self::central(&domains), &tenancy, |r| {
                r.get("/orders", async || "tenant orders");
            });
        }
    }

    /// Central-only routes, registered without tenancy middleware.
    pub fn central_routes(&self) -> impl FnOnce(&mut Router) + 'static {
        let domains = self.central_domains.clone();
        move |router: &mut Router| {
            central_only(router, &Self::central(&domains), |r| {
                r.get("/central/health", async || "central ok");
            })
            .expect("at least one central domain is configured");
        }
    }
}
