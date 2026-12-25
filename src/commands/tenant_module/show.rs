//! Console command `tenant:module:show`: which modules and migrations a type gives, or one tenant has,
//! and why. Read only.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::{TenantModuleStore, failure, plan};
use crate::laravel::ModuleMigrations;
use crate::module_rules::Rules;
use crate::module_types::{TenantProfile, compare, given, why};
use crate::modules::{CORE, ModuleCatalog, TenantModules};
use crate::tenant::TenantId;

/// Show the modules and migrations of one tenant, or of a tenant type. Read only.
#[derive(clap::Parser)]
#[command(name = "tenant:module:show")]
#[command(group = clap::ArgGroup::new("what").args(["id", "tenant_type"]).required(true))]
struct ModuleShow {
    /// The tenant id.
    id: Option<String>,
    /// A type of the module file, in place of a tenant.
    #[arg(long = "type")]
    tenant_type: Option<String>,
}

/// `Stock (inventory)`, or the key alone.
fn named(catalog: &ModuleCatalog, key: &str) -> String {
    let label = catalog.label(key);
    if label == key {
        key.to_owned()
    } else {
        format!("{label} ({key})")
    }
}

/// Each module that is on, why, and its migrations. `state` says how far a migration is.
fn modules(
    console: &mut Console,
    catalog: &ModuleCatalog,
    rules: &Rules,
    type_key: Option<&str>,
    on: &TenantModules,
    lines: &[crate::module_file::MigrationLine],
    state: &dyn Fn(&str) -> &'static str,
) -> laravel::Result<()> {
    for key in on.in_migration_order(catalog).map_err(failure)? {
        let why = why(catalog, rules, type_key, on, &key);
        console.line(format!("{}: {why}", named(catalog, &key)));
        for line in lines.iter().filter(|line| line.module == key) {
            let lacking = line.lacking(on);
            console.line(if lacking.is_empty() {
                format!("  {}{}", line.name, state(&line.name))
            } else {
                format!(
                    "  {} (not run: needs {} too)",
                    line.name,
                    lacking.join(", ")
                )
            });
        }
    }
    Ok(())
}

#[laravel::console::command]
impl ModuleShow {
    async fn handle(
        self,
        store: Inject<dyn TenantModuleStore>,
        migrations: Inject<ModuleMigrations>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let catalog = store.catalog();
        let rules = store.rules().await.map_err(failure)?;
        let lines = migrations.lines(catalog).map_err(failure)?;
        if let Some(key) = &self.tenant_type {
            let mut all = given(catalog, key).map_err(failure)?;
            all.extend(rules.always(catalog).map_err(failure)?);
            let on = TenantModules::from_selection(catalog, all.iter().map(String::as_str))
                .map_err(failure)?;
            console.line(format!("Type: {} ({key})", catalog.types().label(key)));
            return modules(console, catalog, &rules, Some(key), &on, &lines, &|_| "");
        }
        let id = TenantId::new(self.id.as_deref().unwrap_or_default()).map_err(failure)?;
        let stored = store.stored(&id).await.map_err(failure)?;
        let stored = stored.ok_or_else(|| failure(format!("unknown tenant {id}")))?;
        let profile = store.profile(&id).await.map_err(failure)?;
        let known = profile
            .type_key
            .as_deref()
            .filter(|key| catalog.types().get(key).is_some());
        console.line(match (&profile.type_key, known) {
            (_, Some(key)) => format!("Type: {} ({key})", catalog.types().label(key)),
            (Some(key), None) => format!("Type: {key}, which the application no longer has"),
            (None, _) => "Type: none".to_owned(),
        });
        // A type the application lost gives nothing; the rest is still shown.
        let usable = TenantProfile {
            type_key: known.map(str::to_owned),
            off: profile.off.clone(),
        };
        let view = compare(catalog, &rules, &usable, &stored).map_err(failure)?;
        let known_modules = stored
            .iter()
            .map(String::as_str)
            .filter(|key| catalog.contains(key));
        let on = TenantModules::from_selection(catalog, known_modules).map_err(failure)?;
        let done = if view.gone.is_empty() {
            plan::migrations(id.as_str()).await
        } else {
            None
        };
        let state = |name: &str| match &done {
            None => " (state not known)",
            Some(status) if status.pending.iter().any(|p| p == name) => " (waiting)",
            Some(_) => " (done)",
        };
        modules(console, catalog, &rules, known, &on, &lines, &state)?;
        for line in plan::lines(&view, done.as_ref()) {
            console.line(line);
        }
        for key in &view.extra {
            console.line(format!("More than its type: {}", named(catalog, key)));
        }
        for key in profile.off.iter().filter(|key| *key != CORE) {
            console.line(format!("Turned off for this tenant: {key}"));
        }
        Ok(())
    }
}

/// Registers `tenant:module:show`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<ModuleShow>();
}
