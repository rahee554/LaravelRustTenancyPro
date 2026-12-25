//! The tenancy wiring of this application, written by `tenancy:install --engine=postgres`.

use std::error::Error;
use std::sync::Arc;

use laravel::config::database::{ConnectionConfig, PostgresOptions, SslMode};
use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::routing::Router;
use laravel_rust_tenancy_pro::config::TenancyConfig;
use laravel_rust_tenancy_pro::maintenance::{MaintenanceCache, SqlMaintenanceStore};
use laravel_rust_tenancy_pro::middleware::{InitializeTenancy, TenantEngine};
use laravel_rust_tenancy_pro::postgres::{
    PostgresAdminSettings, PostgresConnectionSettings, PostgresTenancy, split_pg_endpoint,
};
use laravel_rust_tenancy_pro::resolver::{TenantResolver, build_with};
use laravel_rust_tenancy_pro::routes::{central_only, tenant_only};
use laravel_rust_tenancy_pro::{
    CORE, CentralDomains, ConnectionSettings, ModuleCatalog, ModuleMigrations, ModuleSpec,
    TenancyServiceProvider, TenantConnection,
};

laravel::db::migrations!(pub fn core_migrations = "tests/fixtures/setup_core_migrations");
laravel::db::migrations!(pub fn inventory_migrations = "tests/fixtures/inventory_migrations");

const TENANT_HEADER: &str = "X-Tenant";
/// The administrator's connection, which makes and drops tenant databases and their logins.
const ADMIN_CONNECTION: &str = "tenant_admin";

#[derive(Clone)]
pub struct Wiring {
    stack: Arc<PostgresTenancy>,
    admin: PostgresOptions,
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
            .unwrap_or_else(|| "postgres".to_owned());
        let central_database = env
            .get::<String>("CENTRAL_DB_NAME")
            .ok_or("CENTRAL_DB_NAME is not set")?;
        let central_domains: Vec<String> =
            env.get::<String>("CENTRAL_DOMAIN").into_iter().collect();

        let server = env
            .get::<String>("TENANT_DB_HOST")
            .ok_or("TENANT_DB_HOST is not set")?;
        let (host, port) = split_pg_endpoint(&server)?;
        // TLS is required unless you say otherwise: `disable`, `prefer`, `require`, `verify-ca`
        // or `verify-full`.
        let ssl_mode = match env.get::<String>("TENANT_DB_SSL_MODE") {
            Some(mode) => mode
                .parse::<SslMode>()
                .map_err(|_| "TENANT_DB_SSL_MODE is not an SSL mode")?,
            None => SslMode::Require,
        };
        let admin = PostgresOptions::new()
            .host(host)
            .port(port)
            .username(
                env.get::<String>("TENANT_DB_USERNAME")
                    .ok_or("TENANT_DB_USERNAME is not set")?,
            )
            .password(
                env.get::<String>("TENANT_DB_PASSWORD")
                    .ok_or("TENANT_DB_PASSWORD is not set")?,
            )
            .database(
                env.get::<String>("TENANT_DB_ADMIN_DATABASE")
                    .unwrap_or_else(|| "postgres".to_owned()),
            )
            .ssl_mode(ssl_mode);

        let tenants = PostgresConnectionSettings::new(ConnectionSettings::from_config(&config))
            .with_ssl_mode(ssl_mode);
        let settings = PostgresAdminSettings::new(
            central_connection.clone(),
            central_database,
            ADMIN_CONNECTION,
            tenants,
        )
        // `tenant:create` refuses these as a tenant's domain.
        .with_central_domains(CentralDomains::parse(&central_domains)?);
        // The package only makes and drops databases with this prefix. With another one than
        // `tenant_`, name the database: `tenant:create acme --database=shop_acme`.
        let settings = match env.get::<String>("TENANT_DB_PREFIX") {
            Some(prefix) => settings.with_database_prefix(prefix),
            None => settings,
        };

        let catalog = ModuleCatalog::new([ModuleSpec::new("inventory")?])?;
        let modules = ModuleMigrations::new()
            .register(CORE, core_migrations)
            .register("inventory", inventory_migrations);

        // `tenant:maintenance on` writes there; every request to a tenant reads it.
        let maintenance = SqlMaintenanceStore::new(central_connection);

        Ok(Self {
            stack: Arc::new(PostgresTenancy::new(settings, catalog, modules)),
            admin,
            tenancy: TenantConnection::from_config(&config)?
                .with_engine(TenantEngine::postgres(tenants)),
            maintenance: MaintenanceCache::with_default_ttl(Arc::new(maintenance)),
            config,
            central_domains,
        })
    }

    /// Adds the administrator's connection. Call it in `with_config`.
    pub fn configure(&self, config: &mut Config) {
        config.database.connections.insert(
            ADMIN_CONNECTION.to_owned(),
            ConnectionConfig::postgres(self.admin.clone()),
        );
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
            self.stack.backend(),
            self.stack.loader(),
            TENANT_HEADER,
            &self.config,
        )
        .with_maintenance(self.maintenance.clone());
        TenancyServiceProvider::new().with_http(resolver, self.tenancy.clone())
    }

    /// Ports the commands and the request path read from the container.
    pub fn register(&self, app: &mut Registrar) {
        self.stack
            .register(app)
            .expect("no other tenancy stack is registered");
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
