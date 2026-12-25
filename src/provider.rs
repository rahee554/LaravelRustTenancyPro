//! The tenancy service provider. Add it in `src/app.rs` with `with_providers`, as the framework's
//! package guide describes.
//!
//! The provider puts the tenancy middleware at the front of the `web` and `api` groups
//! (plan/DECISIONS.md, ARCH-002 decision 3; ADR-0004 section 5). The framework wraps route
//! middleware in the group's (`laravel-rust-http-0.5.0/src/routing/table.rs:839-840`), so only a
//! group position runs before `StartSession` (`web` group: `EncryptCookies`, `StartSession`,
//! `PreventRequestForgery`, `src/http/middleware/pipeline.rs:996-997`). `MiddlewareGroup::prepend`
//! puts its argument's entries, in order, at the start of the group (`pipeline.rs:650-654`), and
//! `Registrar::middleware` changes apply before the application's own middleware callbacks
//! (`laravel-rust-0.5.0/src/container/registrar.rs:404-408`).

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::http::{IntoMiddleware, Middleware, MiddlewareGroup, Next, Request, Response};

use crate::config::TenancyConfig;
use crate::middleware::{
    MaintenanceFront, MaintenanceGuard, ResolverParts, TenantConnection, TenantEngines, not_found,
};
use crate::request_path::{self, Front};

/// Registers tenancy configuration, commands and middleware, and checks the configuration when the
/// application boots.
///
/// Build it with [`with_http`](Self::with_http) to serve tenant requests: every `web` and `api`
/// route then runs the resolver step, then [`TenantConnection`], before any other middleware of
/// its group, so the session is read and saved on the tenant's connection. Without it
/// ([`new`](Self::new)), or with `TENANCY_PRO_ENABLED=false`, both groups answer 404 before any
/// session is read: no request falls back to the central database. At boot the default connection
/// becomes an unregistered sentinel unless the central fallback is explicitly allowed
/// ([`crate::database::fail_closed`]), so code outside a tenant scope fails instead of using the
/// central database.
#[derive(Clone, Default)]
pub struct TenancyServiceProvider {
    /// The resolver step and the connection step; `None` refuses both groups.
    http: Option<(MiddlewareGroup, MiddlewareGroup)>,
    /// The resolver step's caches and lookups, when it is an `InitializeTenancy`.
    resolver: Option<ResolverParts>,
    /// The HTTP layer's engines, registered in the container so `tenant:seed` opens the same ones.
    engines: Option<TenantEngines>,
    /// `with_homepage`'s middleware.
    homepage: Option<crate::site::HomepageFront>,
    /// The HTTP layer's pools, which the console shows.
    #[cfg(feature = "central-console")]
    pools: Option<crate::pool::PoolBudget>,
}

/// In the configuration when the application added its own [`TenancyServiceProvider`], so the console's
/// demo can refuse to run beside it.
#[cfg(feature = "central-console")]
pub(crate) struct OwnTenancy;

impl TenancyServiceProvider {
    /// A provider without HTTP tenancy: configuration, commands and boot checks only. The `web` and
    /// `api` groups answer 404.
    pub fn new() -> Self {
        Self::default()
    }

    /// Serves tenant requests. `resolver` is the application's tenant resolver step: middleware that
    /// puts the request's [`TenantContext`](crate::TenantContext) into its extensions, or leaves it
    /// out when there is no tenant. `tenancy` runs next; build it once
    /// ([`TenantConnection::from_config`]) and pass clones of it to `tenant_only` and
    /// `universal_split`, so all of them share one [`PoolBudget`](crate::PoolBudget).
    ///
    /// The provider also registers `tenancy`'s [`TenantEngines`] in the container, so `tenant:seed`
    /// opens tenant databases on the same ones; and, when there is only one, that
    /// [`TenantEngine`](crate::TenantEngine). Without `with_http`, register either
    /// yourself (`app.instance(..)`) to use `tenant:seed`; it fails closed without one.
    ///
    /// Maintenance is wired by the provider: every address of a tenant in maintenance leads to its
    /// `/maintenance` page. With a `resolver` of your own instead of an
    /// [`InitializeTenancy`](crate::middleware::InitializeTenancy), that holds for tenants found
    /// by their domain; another tenant's routes answer 503 in place.
    pub fn with_http(
        mut self,
        resolver: impl IntoMiddleware + 'static,
        tenancy: TenantConnection,
    ) -> Self {
        self.resolver = ResolverParts::of(&resolver);
        self.engines = Some(tenancy.engines().clone());
        #[cfg(feature = "central-console")]
        {
            self.pools = Some(tenancy.pools().clone());
        }
        self.http = Some((
            MiddlewareGroup::new().with(resolver),
            MiddlewareGroup::new().with(tenancy),
        ));
        self
    }

    /// Shows a tenant's homepage at `/` of its domains, where the application has no route
    /// of its own there. An application route, fallback or `public/index.html` always wins,
    /// and central domains are never served. The logo comes from `storage`. A
    /// `SiteSource` registered as `dyn SiteSource + Send + Sync` is used instead of the
    /// registry's homepages.
    #[must_use]
    pub fn with_homepage(
        mut self,
        central: &crate::CentralDomains,
        storage: crate::storage::StorageSettings,
    ) -> Self {
        self.homepage = Some(crate::site::HomepageFront::new(central.clone(), storage));
        self
    }

    /// For the console's demo, whose tenants are on several engines: uses `step` where
    /// [`with_http`](Self::with_http) put the `TenantConnection` of one engine.
    #[cfg(feature = "central-console")]
    pub(crate) fn with_connection_step(mut self, step: impl IntoMiddleware) -> Self {
        if let Some((_, connection)) = &mut self.http {
            *connection = MiddlewareGroup::new().with(step);
        }
        self
    }

    /// What runs in front of both groups. While the console is mounted, its three trace steps mark
    /// when a request reached each part; they change nothing.
    fn front(&self, config: &Config) -> Option<MiddlewareGroup> {
        let (resolver, connection) = self.http.clone()?;
        let _ = config;
        #[cfg(feature = "central-console")]
        if crate::central_console::mounted(config) {
            use crate::central_console::{trace_resolved, trace_scoped, trace_start};
            return Some(
                MiddlewareGroup::new()
                    .with(trace_start)
                    .with(resolver)
                    .with(MaintenanceGuard)
                    .with(trace_resolved)
                    .with(connection)
                    .with(trace_scoped),
            );
        }
        let group = MiddlewareGroup::new().with(resolver);
        Some(group.with(MaintenanceGuard).with(connection))
    }
}

impl ServiceProvider for TenancyServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
        crate::workflows::configure(config);
        crate::cache::configure(config, env);
        // Only a provider the application added gets here: the console's demo calls the other two
        // hooks of its own.
        #[cfg(feature = "central-console")]
        config.set(OwnTenancy);
    }

    fn register(&self, app: &mut Registrar) {
        // Central schema migrations. Migration and check commands are registered here; the
        // rest are added in later steps (see docs/COMMANDS_PARITY.md).
        crate::migrations::register(app);
        crate::module_backend::declare_stacks(app);
        crate::errorlog::register(app);
        crate::commands::register(app);
        crate::workflows::register(app);
        crate::cache::register(app);
        if let Some(engines) = &self.engines {
            // Code that asks for one `TenantEngine` would use it for every tenant, so with several
            // it finds none and has to ask for `TenantEngines`.
            if let Some(only) = engines.only() {
                app.instance(only.clone());
            }
            app.instance(engines.clone());
        }
        #[cfg(feature = "central-console")]
        if let Some(pools) = &self.pools {
            app.instance(pools.clone());
        }
        // Where backups go without `TENANCY_PRO_BACKUP_DIR`. An application that keeps its tenants
        // elsewhere registers its own.
        let folders = crate::TenantFolders::of_application(&app.config().app.base_path);
        app.instance(folders);
        let central = app.config().database.default.clone();
        app.instance(crate::site::CentralSiteSource::new(central));
        // `TENANCY_PRO_ENABLED=false` refuses here too: the application's own resolver step need
        // not read the setting. Configuration is final in `register`.
        let enabled = app
            .config()
            .get::<TenancyConfig>()
            .is_none_or(|config| config.enabled);
        let state = match &self.http {
            _ if !enabled => Front::Off,
            Some(_) => Front::Tenancy,
            None => Front::NoHttp,
        };
        request_path::register(app, state, self.resolver.as_ref());
        // Before the homepage, and before every route.
        if enabled && (self.http.is_some() || self.homepage.is_some()) {
            let places = self
                .homepage
                .as_ref()
                .map(crate::site::HomepageFront::places);
            let (central, storage) = places.unzip();
            app.middleware().append(MaintenanceFront::new(
                self.resolver.clone(),
                central.unwrap_or_default(),
                storage,
            ));
        }
        if enabled && let Some(homepage) = &self.homepage {
            app.middleware().append(homepage.clone());
            app.instance(crate::site::HomepageMounted);
        }
        let front = match self.front(app.config()) {
            Some(group) if enabled => group,
            _ => MiddlewareGroup::new().with(NoHttpTenancy),
        };
        let api_front = front.clone();
        app.middleware()
            .web(|group| {
                group.prepend(front);
            })
            .api(|group| {
                group.prepend(api_front);
            });
        // Binds each session to its tenant (ADR-0004 section 5), at the end of the `web` group.
        crate::session::register(app);
    }

    async fn boot(&self, _app: &Container) -> laravel::Result<()> {
        let app_config = laravel::config();
        let config = app_config.section::<TenancyConfig>();
        let mut problems = config.problems();
        // Strict mode refuses every session setting but an isolated `database` store. Without
        // strict mode the same findings are warnings: each is passed to `laravel::report`, which
        // logs it through the framework's log channels and error reporters and lets the boot
        // carry on (`laravel-rust-core-0.5.0/src/error.rs:1216-1224`; re-exported at
        // `laravel-rust-0.5.0/src/lib.rs:152-153`). It logs at `error` level
        // (`laravel-rust-core-0.5.0/src/errors/report.rs:53-60`).
        problems.extend(crate::session::boot_problems(
            config,
            &app_config.session,
            |warning| laravel::report(laravel::Error::msg(warning)),
        ));
        problems.extend(crate::workflows::boot_problem(&app_config));
        problems.extend(crate::cache::boot_problems(&app_config));
        problems.extend(crate::module_backend::stack_problem().await);
        if !problems.is_empty() {
            return Err(laravel::Error::msg(problems.join("; ")));
        }
        crate::cache::build_default(&app_config).await?;
        // Security review M1: outside a tenant scope the default connection is an unregistered
        // sentinel, so a query that forgot its scope fails instead of reaching the central pool.
        // Only `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true` keeps the central default, and strict
        // mode refused that above. The framework's `DatabaseManager` is an instance
        // (`laravel-rust-0.5.0/src/db/provider.rs:13`), so `db::manager()` finds it during boot.
        if crate::database::fails_closed(config) {
            crate::database::fail_closed::install(&laravel::db::manager())
                .map_err(laravel::Error::msg)?;
        }
        // A server that died while a restore exchanged a tenant's files left them under another name.
        if let Ok(folders) = laravel::resolve::<crate::TenantFolders>().await {
            for tenant in crate::ops::tenant_backup::scoped::heal_all(&folders) {
                laravel::report(laravel::Error::msg(format!(
                    "a restore of the files of tenant {tenant} was cut off, and its earlier files \
                     could not be put back: rename `files.replaced` in its folder to `files`"
                )));
            }
        }
        Ok(())
    }
}

/// Front of the `web` and `api` groups when the provider has no HTTP tenancy or tenancy is off:
/// refuses every request with the canonical not-found response, before `StartSession` reads a
/// session.
#[derive(Clone, Copy, Debug)]
struct NoHttpTenancy;

impl Middleware for NoHttpTenancy {
    async fn handle(&self, _request: Request, _next: Next) -> laravel::Result<Response> {
        Ok(not_found())
    }
}

#[cfg(test)]
mod tests;
