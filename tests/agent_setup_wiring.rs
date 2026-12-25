//! Compile check for docs/AGENT-SETUP.md step 6: the code below is that snippet, except that the
//! two migration folders point at a folder this crate has. Keep the two in step. The tests below boot
//! that wiring offline; `main` is kept only so the documented `src/main.rs` is compile checked.
//! `agent_setup_wiring/live.rs` runs the documented commands on a live server (`#[ignore]`d).
#![cfg(feature = "mysql")]
#![allow(dead_code)]
#[path = "agent_setup_wiring/live.rs"]
mod live;
#[cfg(feature = "sqlite")]
#[path = "agent_setup_wiring/maintenance.rs"]
mod maintenance;

use laravel_rust_tenancy_pro::{RequestParts, ResolveError};
mod tenancy {
    // src/tenancy.rs
    use std::error::Error;

    use laravel::config::Env;
    use laravel::container::Registrar;
    use laravel::routing::Router;
    use laravel_rust_tenancy_pro::config::TenancyConfig;
    use laravel_rust_tenancy_pro::middleware::InitializeTenancy;
    use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
    use laravel_rust_tenancy_pro::resolver::{TenantResolver, build_with};
    use laravel_rust_tenancy_pro::routes::{central_only, tenant_only};
    use laravel_rust_tenancy_pro::seeding::ModuleSeeders;
    use laravel_rust_tenancy_pro::{
        CORE, CentralDomains, ConnectionSettings, ModuleCatalog, ModuleMigrations, ModuleSpec,
        Secret, TenancyServiceProvider, TenantConnection,
    };

    laravel::db::migrations!(pub fn core_migrations = "tests/fixtures/setup_core_migrations");
    laravel::db::migrations!(pub fn inventory_migrations = "tests/fixtures/inventory_migrations");

    const TENANT_HEADER: &str = "X-Tenant";

    #[derive(Clone)]
    pub struct Wiring {
        stack: MysqlTenancy,
        config: TenancyConfig,
        tenancy: TenantConnection,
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
                .unwrap_or_else(|| "mysql".to_owned());
            let central_database = env
                .get::<String>("CENTRAL_DB_NAME")
                .ok_or("CENTRAL_DB_NAME is not set")?;
            let server = ServerDefaults {
                host: env
                    .get::<String>("TENANT_DB_HOST")
                    .ok_or("TENANT_DB_HOST is not set")?,
                username: env
                    .get::<String>("TENANT_DB_USERNAME")
                    .ok_or("TENANT_DB_USERNAME is not set")?,
                password: Secret::new(
                    env.get::<String>("TENANT_DB_PASSWORD")
                        .ok_or("TENANT_DB_PASSWORD is not set")?,
                ),
            };
            let central_domains: Vec<String> =
                env.get::<String>("CENTRAL_DOMAIN").into_iter().collect();
            let settings = MysqlSettings::new(
                central_connection,
                central_database,
                server,
                ConnectionSettings::from_config(&config),
            )?
            // `tenant:create` refuses these as a tenant's domain.
            .with_central_domains(CentralDomains::parse(&central_domains)?);

            let catalog = ModuleCatalog::new([ModuleSpec::new("inventory")?])?;
            let modules = ModuleMigrations::new()
                .register(CORE, core_migrations)
                .register("inventory", inventory_migrations);

            let mut tenancy = TenantConnection::from_config(&config)?;
            // MariaDB needs its own SQL: without this, sessions and upserts fail there.
            if env
                .get::<String>("DATABASE_URL")
                .is_some_and(|url| url.starts_with("mariadb://"))
            {
                tenancy = tenancy.with_mariadb();
            }

            Ok(Self {
                stack: MysqlTenancy::new(settings, catalog, modules, ModuleSeeders::new()),
                tenancy,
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
                self.stack.backend(),
                self.stack.loader(),
                TENANT_HEADER,
                &self.config,
            );
            TenancyServiceProvider::new().with_http(resolver, self.tenancy.clone())
        }

        /// Ports the commands and the request path read from the container.
        pub fn register(&self, app: &mut Registrar) {
            self.stack.register(app);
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
}

use std::process::ExitCode;

use laravel::Application;
use laravel::config::Env;

fn main() -> ExitCode {
    let wiring = match tenancy::Wiring::from_env(&Env::from_process()) {
        Ok(wiring) => wiring,
        Err(err) => {
            eprintln!("tenancy configuration: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
    Application::configure()
        .with_providers(move |providers| {
            providers.add(http.provider());
        })
        .with_services(move |app| services.register(app))
        .with_routing(move |routing, _config| {
            routing.web(routes.web_routes());
            routing.routes(routes.central_routes());
        })
        .run()
}

const ENV: [(&str, &str); 6] = [
    ("CENTRAL_DB_NAME", "central"),
    ("TENANT_DB_HOST", "127.0.0.1:3306"),
    ("TENANT_DB_USERNAME", "tenant"),
    ("TENANT_DB_PASSWORD", "not-a-real-password"),
    ("CENTRAL_DOMAIN", "central.test"),
    ("DB_CONNECTION", "mysql"),
];

/// Boots the documented wiring: provider, services and both route groups. Nothing connects.
#[laravel::test]
async fn the_documented_wiring_boots_without_a_database() {
    let env: Env = ENV.into_iter().collect();
    let wiring = tenancy::Wiring::from_env(&env).expect("complete settings are accepted");
    let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
    let app = Application::configure()
        // Strict mode refuses the framework's default `cookie` session driver.
        .with_env("SESSION_DRIVER", "database")
        .with_providers(move |providers| {
            providers.add(http.provider());
        })
        .with_services(move |app| services.register(app))
        .with_routing(move |routing, _config| {
            routing.web(routes.web_routes());
            routing.routes(routes.central_routes());
        })
        .try_create()
        .map_err(|err| format!("{err:?}"))
        .expect("the application is created");
    app.boot().await.expect("the application boots");
}

#[test]
fn the_documented_wiring_applies_the_reserved_names_setting() {
    let env: Env = ENV
        .into_iter()
        .chain([
            ("TENANCY_PRO_RESOLVER", "path"),
            ("TENANCY_PRO_RESERVED_NAMES", "billing"),
        ])
        .collect();
    let resolver = tenancy::Wiring::from_env(&env)
        .expect("complete settings are accepted")
        .resolver();
    let at = |path: &str| {
        resolver.resolve(&RequestParts {
            path: path.to_owned(),
            ..RequestParts::default()
        })
    };
    assert_eq!(at("/billing/orders"), Err(ResolveError::Reserved));
    assert!(matches!(at("/acme/orders"), Ok(Some(_))));
}

#[test]
fn the_documented_wiring_refuses_a_missing_setting() {
    for missing in [
        "CENTRAL_DB_NAME",
        "TENANT_DB_HOST",
        "TENANT_DB_USERNAME",
        "TENANT_DB_PASSWORD",
    ] {
        let env: Env = ENV.into_iter().filter(|(key, _)| *key != missing).collect();
        let err = tenancy::Wiring::from_env(&env)
            .err()
            .expect("an incomplete configuration is refused");
        assert_eq!(err.to_string(), format!("{missing} is not set"));
    }
}
