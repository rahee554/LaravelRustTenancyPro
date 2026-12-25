//! The tables the demo makes: in its registry the crate's own central schema, the admin console's
//! tables and the framework's `jobs` and `cache` tables, and in each tenant database the `sessions` table.

use laravel::db::{Connection, Migrations};
use laravel_database::db::migrations::Migrator;

// The macro defines undocumented functions; the lint allow keeps `missing_docs` quiet for them.
#[allow(missing_docs)]
mod generated {
    laravel::db::migrations!(pub fn central = "src/central_console/demo/migrations/central");
    laravel::db::migrations!(pub fn tenant = "src/central_console/demo/migrations/tenant");
    laravel::db::migrations!(pub fn pending = "src/central_console/demo/migrations/pending");
}

/// The registry's migrations.
pub(super) fn central() -> Migrations {
    let mut set = crate::migrations::central_migrations();
    set.add(crate::admin_console::admin_migrations());
    set.add(generated::central());
    set
}

/// What every tenant database gets when it is made.
pub(super) fn first() -> Migrations {
    generated::tenant()
}

/// Everything a tenant database should have; what is left over is pending.
pub(super) fn all() -> Migrations {
    let mut set = generated::tenant();
    set.add(generated::pending());
    set
}

/// Runs the pending migrations of `set` on `connection`.
pub(super) async fn run(connection: &Connection, set: &Migrations) -> laravel::Result<usize> {
    let migrator = Migrator {
        connection: connection.clone(),
        migrations: set,
    };
    migrator.migrate(|_| {}).await
}

/// The names of the migrations that already ran on `connection`.
pub(super) async fn ran(connection: &Connection, set: &Migrations) -> laravel::Result<Vec<String>> {
    let migrator = Migrator {
        connection: connection.clone(),
        migrations: set,
    };
    Ok(migrator.ran().await?.into_iter().map(|m| m.name).collect())
}
