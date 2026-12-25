//! Three made-up modules with their tenant migrations and default data. Invoicing is for every
//! tenant, bookings for some, loyalty for none.

use std::sync::Arc;

use laravel::db::{self, Values};

use crate::ModuleMigrations;
use crate::backend::BackendError;
use crate::module_rules::{Rules, Start};
use crate::module_store::TenancyModules;
use crate::modules::{ModuleCatalog, ModuleSpec};
use crate::seeding::{ModuleSeeders, SeedFuture, SeedTarget, SeederFn};

// The macro defines undocumented functions; the lint allow keeps `missing_docs` quiet for them.
#[allow(missing_docs)]
mod generated {
    laravel::db::migrations!(pub fn shop = "src/admin_console/tests/demo/migrations/shop");
    laravel::db::migrations!(pub fn invoicing = "src/admin_console/tests/demo/migrations/invoicing");
    laravel::db::migrations!(pub fn bookings = "src/admin_console/tests/demo/migrations/bookings");
    laravel::db::migrations!(pub fn loyalty = "src/admin_console/tests/demo/migrations/loyalty");
}

/// Invoicing for every tenant, bookings ticked for a new one, loyalty only when asked for.
pub(super) fn rules() -> Rules {
    Rules::new([
        ("invoicing".to_owned(), Start::Always),
        ("bookings".to_owned(), Start::Default),
    ])
}

/// Writes these `(name, number)` rows into `table` of the tenant.
fn rows(
    table: &'static str,
    number: &'static str,
    values: &'static [(&'static str, i64)],
) -> SeederFn {
    Arc::new(move |_: SeedTarget| -> SeedFuture {
        Box::pin(async move {
            for (name, value) in values {
                let row = Values::new().set("name", *name).set(number, *value);
                db::table(table)
                    .insert(row)
                    .await
                    .map_err(|_| BackendError::new("an insert"))?;
            }
            Ok(())
        })
    })
}

/// The demo's modules. Core holds the sessions and the shop's own tables.
pub(super) fn modules() -> TenancyModules {
    let spec = |key: &str| ModuleSpec::new(key).expect("a key");
    let catalog = ModuleCatalog::new([
        spec("invoicing"),
        spec("bookings"),
        spec("loyalty").requires("invoicing").expect("a key"),
    ])
    .expect("a catalog");
    let migrations = ModuleMigrations::new()
        .register("core", generated::shop)
        .register("invoicing", generated::invoicing)
        .register("bookings", generated::bookings)
        .register("loyalty", generated::loyalty);
    let seeders = ModuleSeeders::new()
        .register(
            "invoicing",
            rows(
                "invoice_templates",
                "due_days",
                &[("Due on receipt", 0), ("Due in 14 days", 14)],
            ),
        )
        .register(
            "bookings",
            rows(
                "services",
                "minutes",
                &[("Consultation", 30), ("Full visit", 60), ("Follow-up", 15)],
            ),
        );
    TenancyModules::new(catalog, migrations, seeders)
}
