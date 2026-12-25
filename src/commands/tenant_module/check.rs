//! Console command `tenant:module:check`: what the module file says, and what is worth a look.
//!
//! The start checks the file, so a wrong one stops this command too, with the entry and what to
//! write. This command reads no database.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::{TenantModuleStore, failure};
use crate::laravel::ModuleMigrations;
use crate::module_file::notes;

/// Check the application's modules, migrations and tenant types. Reads no database.
#[derive(clap::Parser)]
#[command(name = "tenant:module:check")]
struct ModuleCheck {}

#[laravel::console::command]
impl ModuleCheck {
    async fn handle(
        self,
        store: Inject<dyn TenantModuleStore>,
        migrations: Inject<ModuleMigrations>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let catalog = store.catalog();
        let lines = migrations.lines(catalog).map_err(failure)?;
        console.line(format!(
            "OK: {} modules, {} migrations, {} tenant types.",
            catalog.keys().count(),
            lines.len(),
            catalog.types().iter().count()
        ));
        for note in notes(catalog, &lines) {
            console.line(format!("Note: {note}"));
        }
        Ok(())
    }
}

/// Registers `tenant:module:check`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<ModuleCheck>();
}
