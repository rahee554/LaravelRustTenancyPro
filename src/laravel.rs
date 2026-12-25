//! Laravel Rust bridge: builds one tenant's migration set from its enabled ERP modules.
//!
//! The framework's migrator runs every migration in the set it is given. It cannot filter one, so
//! a tenant gets a new `Migrations` set that contains only its own modules (see D-001).

use std::collections::BTreeMap;

use laravel::db::Migrations;

use crate::modules::{ModuleCatalog, ModuleError, TenantModules};

/// Why a tenant's migration set could not be built.
#[derive(Debug)]
#[non_exhaustive]
pub enum MigrationSetError {
    /// The module selection itself is invalid.
    Module(ModuleError),
    /// A module is enabled but no migration set was registered for it. Refusing here is safer than
    /// skipping it: a silently skipped module would leave the tenant's schema incomplete.
    Unregistered(String),
}

impl std::fmt::Display for MigrationSetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Module(err) => write!(f, "{err}"),
            Self::Unregistered(key) => {
                write!(
                    f,
                    "module `{key}` is enabled but has no migrations registered"
                )
            }
        }
    }
}

impl std::error::Error for MigrationSetError {}

impl From<ModuleError> for MigrationSetError {
    fn from(err: ModuleError) -> Self {
        Self::Module(err)
    }
}

/// A module's `migrations!` function.
pub type MigrationsFn = fn() -> Migrations;

/// Migration sets keyed by module. Each entry is the `migrations!` function of one module.
#[derive(Default, Clone)]
pub struct ModuleMigrations {
    sets: BTreeMap<&'static str, MigrationsFn>,
}

impl ModuleMigrations {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers the migrations of one module, usually `my_module::migrations` from a `migrations!`
    /// call. Registering the same key twice replaces the earlier entry.
    pub fn register(mut self, module: &'static str, migrations: MigrationsFn) -> Self {
        self.sets.insert(module, migrations);
        self
    }

    /// The module keys and migration functions one tenant gets, in dependency order.
    /// Fails if an enabled module has no registered set.
    pub fn selection(
        &self,
        catalog: &ModuleCatalog,
        tenant: &TenantModules,
    ) -> Result<Vec<(String, MigrationsFn)>, MigrationSetError> {
        tenant
            .in_migration_order(catalog)?
            .into_iter()
            .map(|key| match self.sets.get(key.as_str()) {
                Some(migrations) => Ok((key, *migrations)),
                None => Err(MigrationSetError::Unregistered(key)),
            })
            .collect()
    }

    /// Builds the migration set for one tenant. Only the tenant's enabled modules are included.
    pub fn for_tenant(
        &self,
        catalog: &ModuleCatalog,
        tenant: &TenantModules,
    ) -> Result<Migrations, MigrationSetError> {
        let mut set = Migrations::default();
        for (_, migrations) in self.selection(catalog, tenant)? {
            set.add(migrations());
        }
        Ok(set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::ModuleSpec;

    fn no_migrations() -> Migrations {
        Migrations::default()
    }

    fn catalog() -> ModuleCatalog {
        ModuleCatalog::new([
            ModuleSpec::new("inventory").unwrap(),
            ModuleSpec::new("sales")
                .unwrap()
                .requires("inventory")
                .unwrap(),
            ModuleSpec::new("serials")
                .unwrap()
                .requires("inventory")
                .unwrap(),
        ])
        .unwrap()
    }

    fn keys(selection: &[(String, MigrationsFn)]) -> Vec<&str> {
        selection.iter().map(|(k, _)| k.as_str()).collect()
    }

    #[test]
    fn tenant_gets_only_its_modules_in_dependency_order() {
        let registry = ModuleMigrations::new()
            .register("core", no_migrations)
            .register("inventory", no_migrations)
            .register("sales", no_migrations)
            .register("serials", no_migrations);
        let tenant = TenantModules::from_selection(&catalog(), ["sales"]).unwrap();
        let selection = registry.selection(&catalog(), &tenant).unwrap();
        assert_eq!(keys(&selection), vec!["core", "inventory", "sales"]);
        assert!(registry.for_tenant(&catalog(), &tenant).is_ok());
    }

    #[test]
    fn electronics_tenant_is_not_given_sales_migrations() {
        let registry = ModuleMigrations::new()
            .register("core", no_migrations)
            .register("inventory", no_migrations)
            .register("sales", no_migrations)
            .register("serials", no_migrations);
        let tenant = TenantModules::from_selection(&catalog(), ["serials"]).unwrap();
        let selection = registry.selection(&catalog(), &tenant).unwrap();
        assert!(!keys(&selection).contains(&"sales"));
        assert_eq!(keys(&selection), vec!["core", "inventory", "serials"]);
    }

    #[test]
    fn enabled_module_without_migrations_fails_closed() {
        let registry = ModuleMigrations::new()
            .register("core", no_migrations)
            .register("inventory", no_migrations);
        let tenant = TenantModules::from_selection(&catalog(), ["sales"]).unwrap();
        let err = registry.selection(&catalog(), &tenant).unwrap_err();
        assert!(
            matches!(err, MigrationSetError::Unregistered(ref k) if k == "sales"),
            "got {err}"
        );
    }
}
