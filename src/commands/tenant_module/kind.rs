//! Console command `tenant:module:type`: gives a tenant its type. It shows the plan, and writes only
//! with `--save`. It turns modules on, never off, and never migrates or seeds.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::{TenantModuleStore, failure};
use crate::module_types::{TenantProfile, TypeOrder, compare};
use crate::tenant::TenantId;

/// Show what giving a tenant a type would do. Changes it with `--save`.
#[derive(clap::Parser)]
#[command(name = "tenant:module:type")]
struct ModuleType {
    /// The tenant id.
    id: String,
    /// A type of the module file.
    #[arg(value_name = "TYPE")]
    tenant_type: String,
    /// Store the type and turn its modules on.
    #[arg(long)]
    save: bool,
    /// Recorded in `tenant_types.set_by`.
    #[arg(long, default_value = "console")]
    by: String,
}

fn list(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

#[laravel::console::command]
impl ModuleType {
    async fn handle(
        self,
        store: Inject<dyn TenantModuleStore>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let id = TenantId::new(&self.id).map_err(failure)?;
        let unknown = || failure(format!("unknown tenant {id}"));
        let stored = store.stored(&id).await.map_err(failure)?;
        let stored = stored.ok_or_else(unknown)?;
        let now = store.profile(&id).await.map_err(failure)?;
        let rules = store.rules().await.map_err(failure)?;
        let wanted = TenantProfile {
            type_key: Some(self.tenant_type.clone()),
            off: now.off,
        };
        let view = compare(store.catalog(), &rules, &wanted, &stored).map_err(failure)?;
        console.line(format!(
            "Type of {id}: {} -> {}",
            now.type_key.as_deref().unwrap_or("none"),
            self.tenant_type
        ));
        console.line(format!("Turns on: {}", list(&view.missing)));
        console.line(format!(
            "Stays on, though not from the new type: {}",
            list(&view.extra)
        ));
        for (key, why) in &view.left_off {
            console.line(format!(
                "Stays off: {key} ({why} is turned off for this tenant)"
            ));
        }
        if !self.save {
            console.line("Nothing was changed. Give --save to change it.");
            return Ok(());
        }
        let order = TypeOrder {
            type_key: self.tenant_type.clone(),
            modules: None,
            expected: Some(view.missing),
        };
        let change = store
            .set_type(&id, &order, &self.by)
            .await
            .map_err(failure)?
            .ok_or_else(unknown)?
            .map_err(failure)?;
        console.line("The type is saved.");
        if !change.added.is_empty() {
            console.line("Next: run tenant:migrate, then tenant:seed for a module with a seeder.");
        }
        Ok(())
    }
}

/// Registers `tenant:module:type`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<ModuleType>();
}
