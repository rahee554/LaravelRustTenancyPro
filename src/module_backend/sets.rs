//! Two stacks in one application must give a tenant the same modules, migrations and seeders:
//! the commands read one registration of each, whichever stack serves the tenant.

use std::collections::BTreeMap;

use laravel::db::Migrations;

use super::names;
use crate::laravel::ModuleMigrations;
use crate::modules::{ModuleCatalog, TenantModules};
use crate::seeding::ModuleSeeders;

/// The migration names of each module of `catalog`; `None` when they cannot be listed.
fn migration_names(
    catalog: &ModuleCatalog,
    migrations: &ModuleMigrations,
) -> Option<BTreeMap<String, Vec<String>>> {
    let all = TenantModules::from_selection(catalog, catalog.keys()).ok()?;
    let selected = migrations.selection(catalog, &all).ok()?;
    Some(
        selected
            .into_iter()
            .map(|(key, migrations)| {
                let mut set = Migrations::default();
                set.add(migrations());
                (key, names(&set))
            })
            .collect(),
    )
}

/// What differs between the two, if anything.
pub(crate) fn differ(
    ours: (&ModuleCatalog, &ModuleMigrations, &ModuleSeeders),
    theirs: (&ModuleCatalog, &ModuleMigrations, &ModuleSeeders),
) -> Option<&'static str> {
    if !ours.0.keys().eq(theirs.0.keys()) {
        return Some("module keys");
    }
    let listed = migration_names(ours.0, ours.1);
    if listed.is_none() || listed != migration_names(theirs.0, theirs.1) {
        return Some("migration names");
    }
    if ours
        .0
        .keys()
        .any(|key| ours.2.has(key) != theirs.2.has(key))
    {
        return Some("seeder names");
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::modules::ModuleSpec;
    use crate::seeding::SeedFuture;

    laravel::db::migrations!(fn canary = "tests/fixtures/tenant_migrations");

    fn catalog(more: &[&str]) -> ModuleCatalog {
        let specs = more.iter().map(|k| ModuleSpec::new(*k).expect("a key"));
        ModuleCatalog::new(specs).expect("a catalog")
    }

    #[test]
    fn different_keys_migrations_or_seeders_are_told_apart() {
        let core = catalog(&[]);
        let migrated = ModuleMigrations::new().register("core", canary);
        let empty = ModuleMigrations::new().register("core", Migrations::default);
        let none = ModuleSeeders::new();
        let seeded = ModuleSeeders::new().register(
            "core",
            Arc::new(|_| -> SeedFuture { Box::pin(async { Ok(()) }) }),
        );
        let ours = (&core, &migrated, &none);
        assert_eq!(differ(ours, ours), None);
        let more = catalog(&["shop"]);
        assert_eq!(differ(ours, (&more, &migrated, &none)), Some("module keys"));
        assert_eq!(
            differ(ours, (&core, &empty, &none)),
            Some("migration names")
        );
        assert_eq!(
            differ(ours, (&core, &migrated, &seeded)),
            Some("seeder names")
        );
    }
}
