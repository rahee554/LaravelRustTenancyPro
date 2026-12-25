//! `TenancyConsoleProvider`: decides the gate, sets up the test page and its probes, and fails boot
//! with the reason when the page is refused. The page's addresses are the Admin Console's.

use std::sync::{Arc, OnceLock};

use laravel::config::queue::FailedJobs;
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use super::access::ProbeAccess;
use super::demo::{self, Demo, DemoSettings};
use super::door::ProbeDoor;
use super::gate::Decision;
use super::job::RESULT_DIR;
use super::mounting::{self, TestPage, switches};
use super::options::{ConsoleConfig, ConsoleOptions};
use super::probes;
use super::state::ConsoleState;
use crate::admin_console::AdminSettings;

/// Adds the test page to the Admin Console (ADR-0011).
///
/// In an application without tenants of its own, one line gives the console, the page and tenants
/// to test:
///
/// ```ignore
/// providers.add(TenancyConsoleProvider::demo());
/// ```
///
/// In an application that already uses the crate, add it after the two providers it needs:
///
/// ```ignore
/// providers.add(TenancyServiceProvider::new().with_http(resolver, tenancy));
/// providers.add(TenancyAdminProvider::new().with_central_domains(central_domains));
/// providers.add(TenancyConsoleProvider::new(ConsoleOptions::new().with_probe_tables()));
/// ```
///
/// With `TENANCY_PRO_CONSOLE` unset or `false` it does nothing at all. With it `true`, the page is
/// there only when `APP_ENV` is exactly `local` or `testing` and strict mode is off, otherwise boot
/// fails with the reason; and only while `TENANCY_PRO_ADMIN=true`, because nobody but a signed-in
/// owner may run a test.
#[derive(Clone, Default)]
pub struct TenancyConsoleProvider {
    options: ConsoleOptions,
    demo: bool,
    started: Arc<Started>,
}

/// What the hooks hand to each other.
#[derive(Default)]
struct Started {
    /// The gate's answer when the configuration was still being read.
    early: OnceLock<Decision>,
    redis: OnceLock<bool>,
    settings: OnceLock<DemoSettings>,
    demo: OnceLock<Result<Demo, String>>,
}

impl std::fmt::Debug for TenancyConsoleProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenancyConsoleProvider")
            .field("options", &self.options)
            .field("demo", &self.demo)
            .finish_non_exhaustive()
    }
}

impl TenancyConsoleProvider {
    /// A test page for the application's own tenants, in the console of its own
    /// [`TenancyAdminProvider`](crate::TenancyAdminProvider).
    pub fn new(options: ConsoleOptions) -> Self {
        Self {
            options,
            ..Self::default()
        }
    }

    /// A test page with tenants the crate makes itself, for an application that has none: ten on
    /// SQLite, and two each on MySQL or MariaDB and on PostgreSQL when their servers are given by
    /// environment variables. It brings its own `TenancyServiceProvider` and `TenancyAdminProvider`;
    /// do not add others. `tenancy:demo-link` says what is left to set and prints a sign-in link.
    ///
    /// It writes to a registry file, folders, databases and logins of its own only, and refuses
    /// ones it did not make.
    pub fn demo() -> Self {
        Self {
            demo: true,
            ..Self::default()
        }
    }
}

/// Whether this process is the queue worker of the Workers test.
fn is_test_worker() -> bool {
    std::env::var_os(RESULT_DIR).is_some()
}

impl ServiceProvider for TenancyConsoleProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        // Reads `ConsoleConfig` (and this crate's other sections) even when the application did
        // not add `TenancyServiceProvider` first. The application's config files run later.
        config.discover(env!("CARGO_CRATE_NAME"), env);
        config.set(TestPage { demo: self.demo });
        let early = switches(config);
        if early == Decision::Mount {
            let redis = env
                .get::<String>("REDIS_URL")
                .is_some_and(|url| !url.is_empty());
            let _ = self.started.redis.set(redis);
            if self.demo {
                demo::configure(config);
                let _ = self.started.settings.set(DemoSettings::from_env(env));
            }
            if is_test_worker() {
                // The refused job of the test is not one of the application's failed jobs.
                config.queue.failed = FailedJobs::Discard;
            }
        }
        let _ = self.started.early.set(early);
    }

    fn register(&self, app: &mut Registrar) {
        if self.demo {
            // Also while the page is off: the command then says what to set, or refuses.
            crate::admin_console::register_demo_link(app);
        }
        // `boot` says why nothing is registered.
        if !mounting::mounted(app.config()) || self.started.early.get() != Some(&Decision::Mount) {
            return;
        }
        let mut options = self.options.clone();
        if let Some(settings) = self.started.settings.get() {
            let built = Demo::new(app.config(), settings.clone());
            if let Ok(demo) = &built {
                demo.register(app);
                options = demo.options();
            }
            let _ = self.started.demo.set(built.map_err(|e| e.to_string()));
        }
        let config = app.config();
        let token = config.section::<AdminSettings>().token.secret();
        let access = ProbeAccess::new(token, &config.section::<ConsoleConfig>().api_prefix);
        let redis = self.started.redis.get().copied().unwrap_or(false);
        app.instance(ConsoleState::new(options, redis, access.clone()));

        // Before the `web` group reads a session.
        app.middleware().append(ProbeDoor::new(&access));
        let for_web = access.clone();
        app.routing()
            .api(move |route| probes::api_routes(route, &access))
            .web(move |route| probes::web_routes(route, &for_web));
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config();
        let decided = switches(config);
        if let Decision::Refuse(reason) = decided {
            return Err(laravel::Error::msg(reason));
        }
        if self
            .started
            .early
            .get()
            .is_some_and(|early| *early != decided)
        {
            return Err(laravel::Error::msg(
                "the application's own configuration changes the console's switches; set \
                 TENANCY_PRO_CONSOLE, TENANCY_PRO_ADMIN, TENANCY_PRO_STRICT_MODE and APP_ENV in \
                 the environment only",
            ));
        }
        if decided == Decision::Off {
            if config
                .get::<ConsoleConfig>()
                .is_some_and(|console| console.enabled)
            {
                tracing::warn!(
                    "TENANCY_PRO_CONSOLE=true shows no test page while TENANCY_PRO_ADMIN is not \
                     true: only a signed-in owner of the admin console may run a test"
                );
            }
            return Ok(());
        }
        if let Some(reason) = mounting::provider_problem(config) {
            return Err(laravel::Error::msg(reason));
        }
        match self.started.demo.get() {
            None => Ok(()),
            Some(Err(reason)) => Err(laravel::Error::msg(reason.clone())),
            Some(Ok(demo)) => demo.boot(app, is_test_worker()).await,
        }
    }
}
