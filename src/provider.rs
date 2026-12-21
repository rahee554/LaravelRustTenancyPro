//! The tenancy service provider. Add it in `src/app.rs` with `with_providers`, as the framework's
//! package guide describes.
//!
//! The provider puts the tenancy middleware at the front of the `web` and `api` groups
//! (plan/DECISIONS.md, ARCH-002 decision 3; ADR-0004 section 5). The framework wraps route
//! middleware in the group's (`laravel-rust-http-0.3.0/src/routing/table.rs:858-859`), so only a
//! group position runs before `StartSession` (`web` group: `EncryptCookies`, `StartSession`,
//! `PreventRequestForgery`, `src/http/middleware/pipeline.rs:989`). `MiddlewareGroup::prepend`
//! puts its argument's entries, in order, at the start of the group (`pipeline.rs:643-647`), and
//! `Registrar::middleware` changes apply before the application's own middleware callbacks
//! (`laravel-rust-0.3.0/src/container/registrar.rs:331-336`).

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::http::{IntoMiddleware, Middleware, MiddlewareGroup, Next, Request, Response};

use crate::config::TenancyConfig;
use crate::middleware::{TenantConnection, TenantEngine, not_found};

/// Registers tenancy configuration, commands and middleware, and checks the configuration when the
/// application boots.
///
/// Build it with [`with_http`](Self::with_http) to serve tenant requests: every `web` and `api`
/// route then runs the resolver step, then [`TenantConnection`], before any other middleware of
/// its group, so the session is read and saved on the tenant's connection. Without it
/// ([`new`](Self::new)), both groups answer 404 before any session is read: no request falls back
/// to the central database. At boot the default connection becomes an unregistered sentinel
/// unless the central fallback is explicitly allowed ([`crate::database::fail_closed`]), so code
/// outside a tenant scope fails instead of using the central database.
#[derive(Clone, Default)]
pub struct TenancyServiceProvider {
    /// The resolver step followed by `TenantConnection`; `None` refuses both groups.
    http: Option<MiddlewareGroup>,
    /// The HTTP layer's engine, registered in the container so `tenant:seed` opens the same one.
    engine: Option<TenantEngine>,
}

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
    /// The provider also registers `tenancy`'s [`TenantEngine`] in the container, so `tenant:seed`
    /// opens tenant databases on the same engine. Without `with_http`, register a `TenantEngine`
    /// yourself (`app.instance(..)`) to use `tenant:seed`; it fails closed without one.
    pub fn with_http(mut self, resolver: impl IntoMiddleware, tenancy: TenantConnection) -> Self {
        self.engine = Some(tenancy.engine().clone());
        self.http = Some(MiddlewareGroup::new().with(resolver).with(tenancy));
        self
    }
}

impl ServiceProvider for TenancyServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        // Central schema migrations. Migration and check commands are registered here; the
        // rest are added in later steps (see docs/COMMANDS_PARITY.md).
        crate::migrations::register(app);
        crate::commands::register(app);
        if let Some(engine) = &self.engine {
            app.instance(engine.clone());
        }
        let front = match &self.http {
            Some(group) => group.clone(),
            None => MiddlewareGroup::new().with(NoHttpTenancy),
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
        // carry on (`laravel-rust-core-0.3.0/src/error.rs:888-919`; re-exported at
        // `laravel-rust-0.3.0/src/lib.rs:147-150`). It logs at `error` level
        // (`laravel-rust-core-0.3.0/src/errors/report.rs:52-58`).
        problems.extend(crate::session::boot_problems(
            config,
            &app_config.session,
            |warning| laravel::report(laravel::Error::msg(warning)),
        ));
        if !problems.is_empty() {
            return Err(laravel::Error::msg(problems.join("; ")));
        }
        // Security review M1: outside a tenant scope the default connection is an unregistered
        // sentinel, so a query that forgot its scope fails instead of reaching the central pool.
        // Only `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true` keeps the central default, and strict
        // mode refused that above. The framework's `DatabaseManager` is an instance
        // (`laravel-rust-0.4.0/src/db/provider.rs:13`), so `db::manager()` finds it during boot.
        if crate::database::fails_closed(config) {
            crate::database::fail_closed::install(&laravel::db::manager())
                .map_err(laravel::Error::msg)?;
        }
        Ok(())
    }
}

/// Front of the `web` and `api` groups when the provider has no HTTP tenancy: refuses every request
/// with the canonical not-found response, before `StartSession` reads a session.
#[derive(Clone, Copy, Debug)]
struct NoHttpTenancy;

impl Middleware for NoHttpTenancy {
    async fn handle(&self, _request: Request, _next: Next) -> laravel::Result<Response> {
        Ok(not_found())
    }
}
