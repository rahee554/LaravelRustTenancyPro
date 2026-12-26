//! The migrations of a small tenant, for the unit tests: loaded once, because a file may be a module
//! only once.

laravel::db::migrations!(pub(crate) fn core_migrations = "tests/fixtures/tenant_migrations");
