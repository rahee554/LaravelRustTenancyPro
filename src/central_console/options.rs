//! Console settings: the `TENANCY_PRO_CONSOLE*` configuration section and the code-side options.

use std::sync::Arc;

use laravel::config::Section;

use super::directory::{CentralDirectory, ConsoleDirectory};
use super::fixtures::{ConsoleFixtures, ProbeTables};

/// The Admin Console's prefix: the test page is one of its pages.
pub const PREFIX: &str = crate::admin_console::PREFIX;

/// Runs at once without [`ConsoleOptions::with_max_jobs`], and the most it accepts.
const DEFAULT_JOBS: usize = 4;
const MAX_JOBS: usize = 32;

/// Console settings, read from the environment when the application starts.
#[derive(Clone, Debug, Section)]
pub struct ConsoleConfig {
    /// Asks for the test page. The provider still refuses it outside `APP_ENV=local|testing` and in
    /// strict mode, and fails boot when it does.
    #[env("TENANCY_PRO_CONSOLE", default = false)]
    pub enabled: bool,

    /// The prefix of the application's API routes, where the tenant probes are. Only an application
    /// that changed it with `Routing::api_prefix` sets this.
    #[env("TENANCY_PRO_CONSOLE_API_PREFIX", default = "/api")]
    pub api_prefix: String,
}

impl ConsoleConfig {
    /// The problem with `TENANCY_PRO_CONSOLE_API_PREFIX`, if any.
    pub fn problem(&self) -> Option<String> {
        (!is_plain_prefix(&self.api_prefix)).then(|| {
            format!(
                "TENANCY_PRO_CONSOLE_API_PREFIX must be a plain path such as /api, not {:?}",
                self.api_prefix
            )
        })
    }
}

/// Characters of a plain URL path: the probes' addresses are built from it.
fn is_plain_prefix(prefix: &str) -> bool {
    prefix.is_empty()
        || prefix.starts_with('/')
            && prefix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/-_.".contains(c))
}

/// Code-side console options, passed to
/// [`TenancyConsoleProvider::new`](super::TenancyConsoleProvider::new). Cloning shares the same
/// directory and fixtures.
#[derive(Clone)]
#[non_exhaustive]
pub struct ConsoleOptions {
    directory: Arc<dyn ConsoleDirectory>,
    fixtures: Option<Arc<dyn ConsoleFixtures>>,
    max_jobs: usize,
    operations: bool,
}

impl Default for ConsoleOptions {
    fn default() -> Self {
        Self {
            directory: Arc::new(CentralDirectory::default()),
            fixtures: None,
            max_jobs: DEFAULT_JOBS,
            operations: false,
        }
    }
}

impl std::fmt::Debug for ConsoleOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleOptions")
            .field("fixtures", &self.fixtures.is_some())
            .field("max_jobs", &self.max_jobs)
            .field("operations", &self.operations)
            .finish_non_exhaustive()
    }
}

impl ConsoleOptions {
    /// Default options: tenants from the crate's central tables ([`CentralDirectory`]), nothing
    /// written to a tenant database, four runs at a time, and no tenant operations.
    pub fn new() -> Self {
        Self::default()
    }

    /// Lists the tenants of an application that keeps them somewhere else than the crate's central
    /// tables.
    #[must_use]
    pub fn with_directory(mut self, directory: impl ConsoleDirectory) -> Self {
        self.directory = Arc::new(directory);
        self
    }

    /// Lets the console create its own tables (`tenancy_pro_console_*`) in a tenant's database and
    /// write test rows to them. Without it the squares that need them report why they did not run.
    #[must_use]
    pub fn with_probe_tables(self) -> Self {
        self.with_fixtures(ProbeTables)
    }

    /// [`with_probe_tables`](Self::with_probe_tables) with the application's own way of creating
    /// the tables.
    #[must_use]
    pub fn with_fixtures(mut self, fixtures: impl ConsoleFixtures) -> Self {
        self.fixtures = Some(Arc::new(fixtures));
        self
    }

    /// Runs at once, from 1 to 32 (other values are moved into that range). A run over the limit
    /// is refused and the page tries it again.
    #[must_use]
    pub fn with_max_jobs(mut self, jobs: usize) -> Self {
        self.max_jobs = jobs.clamp(1, MAX_JOBS);
        self
    }

    /// Lets the page activate, suspend, back up, migrate and put in maintenance the application's
    /// own tenants. Off by default. Restoring and deleting stay commands: the page shows them.
    #[must_use]
    pub fn with_tenant_operations(mut self) -> Self {
        self.operations = true;
        self
    }

    pub(super) fn directory(&self) -> &Arc<dyn ConsoleDirectory> {
        &self.directory
    }

    pub(super) fn fixtures(&self) -> Option<&Arc<dyn ConsoleFixtures>> {
        self.fixtures.as_ref()
    }

    pub(super) fn max_jobs(&self) -> usize {
        self.max_jobs
    }

    pub(super) fn operations(&self) -> bool {
        self.operations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off() {
        let config = ConsoleConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.problem(), None);
    }

    #[test]
    fn options_are_closed_by_default_and_jobs_are_bounded() {
        let options = ConsoleOptions::new();
        assert!(options.fixtures().is_none() && !options.operations());
        assert_eq!(options.max_jobs(), 4);
        assert_eq!(options.clone().with_max_jobs(0).max_jobs(), 1);
        assert_eq!(options.with_max_jobs(500).max_jobs(), 32);
    }

    #[test]
    fn the_api_prefix_is_a_plain_path() {
        for (prefix, good) in [
            ("/api", true),
            ("", true),
            ("/v1/api", true),
            ("api", false),
            ("/a\"b", false),
        ] {
            let config = ConsoleConfig {
                api_prefix: prefix.to_owned(),
                ..ConsoleConfig::default()
            };
            assert_eq!(config.problem().is_none(), good, "{prefix:?}");
        }
    }
}
