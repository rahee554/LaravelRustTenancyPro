//! The application's modules, their migrations and the types of tenant, from one JSON file.
//!
//! The file names; Rust defines. Migrations and seeders stay Rust code of the application, which
//! hands over the whole set once; the file says which module each belongs to. Everything is
//! checked before anything runs: [`AppModules::from_json`] fails on an unknown field, module or
//! migration, on a migration that no module names, on one named twice, and on a circle of needs.
//! `docs/MODULES.md` describes the file.
//!
//! This is behind the `laravel` feature because `serde_json` and `Migrations` come with it. Only
//! [`AppModules`] touches the framework.

mod check;
mod lines;
mod read;
mod resolve;

use std::fmt;

use laravel::db::Migrations;
use laravel_database::db::migrations::MigrationsInternals as _;

pub use lines::{MigrationLine, notes, select};

use crate::laravel::ModuleMigrations;
use crate::modules::ModuleCatalog;
use crate::seeding::ModuleSeeders;

/// Why the module file is refused. The text names the entry and says what to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleFileError(String);

impl ModuleFileError {
    fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl fmt::Display for ModuleFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "module file: {}", self.0)
    }
}

impl std::error::Error for ModuleFileError {}

/// What the file and the application's code give together: the three values every stack of the
/// package takes.
#[derive(Clone)]
pub struct AppModules {
    /// The modules, with their labels, rules and the types of tenant.
    pub catalog: ModuleCatalog,
    /// The tenant migrations, each with its module.
    pub migrations: ModuleMigrations,
    /// The default data of each module.
    pub seeders: ModuleSeeders,
}

impl AppModules {
    /// Reads `json` and checks it against every tenant migration and seeder of the application.
    ///
    /// `migrations` is all of them, usually one `migrations!` folder. `seeders` are registered
    /// under the names the file uses, not under modules.
    ///
    /// ```ignore
    /// let modules = AppModules::from_json(
    ///     include_str!("../modules.json"),
    ///     tenant_migrations(),
    ///     ModuleSeeders::new().register("UnitsSeeder", Arc::new(units)),
    /// )?;
    /// ```
    pub fn from_json(
        json: &str,
        migrations: Migrations,
        seeders: ModuleSeeders,
    ) -> Result<Self, ModuleFileError> {
        let file = check::check(read::read(json)?)?;
        // `by_name` keeps one of two equal names; the framework would refuse the set.
        migrations.validate().map_err(ModuleFileError::new)?;
        let names: Vec<&str> = migrations.by_name().into_keys().collect();
        let lines = resolve::lines(&file.migrations, &names)?;
        let seeders = resolve::seeders(&file.seeders, &seeders)?;
        Ok(Self {
            migrations: ModuleMigrations::of_file(migrations, lines, &file.catalog),
            catalog: file.catalog,
            seeders,
        })
    }
}

impl fmt::Debug for AppModules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppModules")
            .field("catalog", &self.catalog)
            .finish_non_exhaustive()
    }
}

// The only `TenantAdmin` for SQLite tenants comes with the console.
#[cfg(all(test, feature = "sqlite", feature = "admin-console"))]
mod scenario_tests;
#[cfg(test)]
mod tests;
