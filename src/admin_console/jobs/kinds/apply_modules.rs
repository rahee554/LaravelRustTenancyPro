//! After the rules changed: turn on, for one tenant, what every tenant has.

use super::ItemContext;
use crate::admin_console::module_view;
use crate::module_rules::Change;
use crate::tenant::TenantId;

pub(super) async fn run(ctx: &ItemContext) -> Result<String, String> {
    let unread = || "The modules could not be read.".to_owned();
    let modules = module_view::registered()
        .await
        .map_err(|_| unread())?
        .ok_or_else(|| "No modules are registered.".to_owned())?;
    let id = TenantId::new(&ctx.target).map_err(|_| "This is no tenant id.".to_owned())?;
    let always = modules
        .rules
        .always(modules.catalog())
        .map_err(|_| unread())?;
    let mut added = Vec::new();
    for module in always {
        let change = Change::On(module);
        match modules.store.change(&id, &change, &ctx.actor).await {
            Ok(Some(Ok(diff))) => added.extend(diff.added),
            Ok(Some(Err(refusal))) => return Err(format!("{refusal}.")),
            Ok(None) => return Err("The module store does not know this tenant.".to_owned()),
            Err(_) => return Err("The change could not be stored.".to_owned()),
        }
    }
    Ok(if added.is_empty() {
        "Nothing to change.".to_owned()
    } else {
        format!("Turned on: {}. Migrate to finish.", added.join(", "))
    })
}
