//! The central schema (`tenants` and `domains`) as package migrations.
//!
//! These run on the central database only. Tenant databases get their module migrations through
//! [`crate::ModuleMigrations`].

use laravel::container::Registrar;

// The macro defines an undocumented function; the lint allow keeps `missing_docs` quiet for it.
#[allow(missing_docs)]
mod generated {
    laravel::db::migrations!(pub fn central_migrations = "src/database/migrations");
}

/// The package's central migrations. `mysql::schema` re-exports this, so the directory is loaded once.
pub use generated::central_migrations;

/// Adds the central schema migrations to the application's migration set.
pub fn register(app: &mut Registrar) {
    app.migrations().add(central_migrations());
}

#[cfg(all(test, feature = "sqlite"))]
pub(crate) mod render;

#[cfg(test)]
mod tests {
    use super::*;

    /// Registers through the real `Registrar` (built by the application builder), then reads the
    /// assembled set the framework binds as a service. `Migrations` has no len or iter API, but
    /// derives `Debug`, which lists each migration's name.
    // Holding the std lock across awaits is the point: it keeps the whole test serial.
    #[allow(clippy::await_holding_lock)]
    #[laravel::test]
    async fn register_adds_central_migrations_to_the_application_set() {
        let _serial = crate::middleware::test_support::serial();
        let app = laravel::Application::configure()
            .with_services(register)
            .try_create()
            .expect("application builds");
        let set = app
            .scope(async || laravel::resolve::<laravel::db::Migrations>().await)
            .await
            .expect("the framework binds the registered migration set");
        let listing = format!("{:?}", *set);
        assert!(
            listing.contains("create_tenants_table"),
            "tenants migration missing: {listing}"
        );
        assert!(
            listing.contains("create_domains_table"),
            "domains migration missing: {listing}"
        );
    }
}
