//! The settings, and what the application registered in the container.

use laravel::container::Inject;

use super::report::Report;
use crate::backend::TenancyBackend;
use crate::commands::{ServerDirectory, TenantModuleStore};
use crate::config::TenancyConfig;
use crate::middleware::{EngineError, TenantEngines, registered_engines};
use crate::ops::admin::TenantAdmin;
use crate::ops::backup::TenantConnections;
use crate::ops::delete::DeletionSchedule;
use crate::queue::TenantLoader;
use crate::seeding::SeedLedger;

/// The ports the checks use. A missing one is a finding, never an error.
pub(super) struct Wiring {
    pub(super) backend: Option<Inject<dyn TenancyBackend>>,
    pub(super) admin: Option<Inject<dyn TenantAdmin>>,
    pub(super) servers: Option<Inject<dyn ServerDirectory>>,
    pub(super) connections: Option<Inject<dyn TenantConnections>>,
    engines: Result<Option<TenantEngines>, EngineError>,
    loader: bool,
    modules: bool,
    seeds: bool,
    deletions: bool,
}

pub(super) fn settings(report: &mut Report) {
    let config = laravel::config();
    let Some(tenancy) = config.get::<TenancyConfig>() else {
        report.fail(
            "settings",
            "the tenancy configuration is not loaded",
            "add TenancyServiceProvider with `with_providers`",
        );
        return;
    };
    let problems = tenancy.problems();
    for problem in &problems {
        report.fail(
            "settings",
            problem.clone(),
            "correct the variable and restart",
        );
    }
    if !tenancy.enabled {
        report.warn(
            "settings",
            "tenancy is off: every web and api route answers 404",
            "set TENANCY_PRO_ENABLED=true",
        );
    } else if problems.is_empty() {
        report.ok("settings", "the TENANCY_PRO_* values are valid");
    }
}

impl Wiring {
    pub(super) async fn resolve() -> Self {
        let engines = registered_engines().await;
        Self {
            backend: laravel::resolve::<dyn TenancyBackend>().await.ok(),
            admin: laravel::resolve::<dyn TenantAdmin>().await.ok(),
            servers: laravel::resolve::<dyn ServerDirectory>().await.ok(),
            connections: laravel::resolve::<dyn TenantConnections>().await.ok(),
            engines,
            loader: laravel::resolve::<dyn TenantLoader>().await.is_ok(),
            modules: laravel::resolve::<dyn TenantModuleStore>().await.is_ok(),
            seeds: laravel::resolve::<dyn SeedLedger>().await.is_ok(),
            deletions: laravel::resolve::<dyn DeletionSchedule>().await.is_ok(),
        }
    }

    /// The engines the application serves its tenants on.
    pub(super) fn engines(&self) -> Option<&TenantEngines> {
        self.engines.as_ref().ok()?.as_ref()
    }

    /// One finding per missing part, or one `ok`.
    pub(super) fn report(&self, report: &mut Report) {
        const REGISTER: &str = "register it in `with_services` (MysqlTenancy, PostgresTenancy and \
             TenancyModules::with_backend register every port)";
        let mut complete = true;
        for (present, name) in [
            (self.backend.is_some(), "TenancyBackend"),
            (self.admin.is_some(), "TenantAdmin"),
            (self.loader, "TenantLoader"),
        ] {
            if !present {
                complete = false;
                report.fail("wiring", format!("{name} is not registered"), REGISTER);
            }
        }
        match &self.engines {
            Ok(Some(_)) => {}
            Ok(None) => {
                complete = false;
                report.fail(
                    "wiring",
                    "no TenantEngine is registered: tenant requests, seeding and jobs fail closed",
                    "build the provider with TenancyServiceProvider::new().with_http(..)",
                );
            }
            Err(why) => {
                complete = false;
                report.fail(
                    "wiring",
                    format!("{why}: seeding and jobs fail closed"),
                    "register TenantEngines only; `with_http` does it",
                );
            }
        }
        for (present, name, command) in [
            (self.modules, "TenantModuleStore", "tenant:module:*"),
            (
                self.connections.is_some(),
                "TenantConnections",
                "tenant:backup and tenant:restore",
            ),
            (self.seeds, "SeedLedger", "tenant:seed"),
            (self.deletions, "DeletionSchedule", "tenant:schedule-drop"),
        ] {
            if !present {
                complete = false;
                report.warn(
                    "wiring",
                    format!("{name} is not registered: {command} will not run"),
                    REGISTER,
                );
            }
        }
        if complete {
            report.ok("wiring", "every port is registered");
        }
    }
}

/// A registration that took the place of the package's backend.
pub(super) async fn replaced(report: &mut Report) {
    if let Some(problem) = crate::module_backend::stack_problem().await {
        let fix = "remove the second registration, or allow it with allow_replacement()";
        report.fail("wiring", problem, fix);
    }
}

/// The admin connection's server, through the port `tenancy:server-status` uses.
pub(super) async fn server(report: &mut Report, wiring: &Wiring) {
    let Some(servers) = &wiring.servers else {
        report.skip("server", "no ServerDirectory is registered");
        return;
    };
    let fix = "check that the database server runs and the admin connection may log in";
    if servers.admin_server().is_err() {
        report.fail(
            "server",
            "the admin connection's server cannot be told",
            fix,
        );
    } else if servers.ping_admin().await.is_err() {
        report.fail("server", "the admin connection does not answer", fix);
    } else {
        report.ok("server", "the admin connection answers");
    }
}
