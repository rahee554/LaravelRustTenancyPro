//! Two stacks in one application must give a tenant the same modules, migrations and seeders:
//! the commands read one registration of each, whichever stack serves the tenant.

use crate::laravel::ModuleMigrations;
use crate::modules::ModuleCatalog;
use crate::seeding::ModuleSeeders;

/// What differs between the two, if anything.
pub(crate) fn differ(
    ours: (&ModuleCatalog, &ModuleMigrations, &ModuleSeeders),
    theirs: (&ModuleCatalog, &ModuleMigrations, &ModuleSeeders),
) -> Option<&'static str> {
    if !ours.0.keys().eq(theirs.0.keys()) {
        return Some("module keys");
    }
    if ours.0.types() != theirs.0.types() {
        return Some("tenant types");
    }
    let listed = ours.1.lines(ours.0).ok();
    if listed.is_none() || listed != theirs.1.lines(theirs.0).ok() {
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

    use laravel::db::Migrations;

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
