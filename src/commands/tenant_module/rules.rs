//! Console command `tenant:module:rules`: which modules every tenant has, which are ticked for a new
//! tenant, and which are only given on request. The Modules page of the Admin Console changes the
//! same rules, with the same checks, and both write the same audit log.
//!
//! Without `--save` it only shows what would change. A save turns the modules of every tenant on for
//! the tenants that lack them. It never migrates, and never turns a module off.

use std::collections::{BTreeMap, BTreeSet};

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::{TenantModuleStore, failure};
use crate::backend::TenancyBackend;
use crate::module_rules::{Change, Rules, Start};
use crate::modules::{CORE, ModuleCatalog};
use crate::optional::optional;
use crate::tenant::TenantId;

const CHANGED: &str = "the rules were saved by someone else meanwhile; nothing was saved. Run the \
    command again without --save and look at them";

/// Show or change which modules tenants get. Shows only, unless `--save` is given.
#[derive(clap::Parser)]
#[command(name = "tenant:module:rules")]
struct ModuleRules {
    /// `<module>=always` (every tenant has it), `<module>=default` (ticked for a new tenant) or
    /// `<module>=request` (only on request). A module that is not named keeps its rule.
    #[arg(value_name = "MODULE=RULE")]
    rules: Vec<String>,
    /// Save the rules, and turn the modules of every tenant on where they are missing.
    #[arg(long)]
    save: bool,
    /// Recorded in the audit log and in `tenant_modules.enabled_by`.
    #[arg(long, default_value = "console")]
    by: String,
}

/// The modules a rule can be for.
fn modules(catalog: &ModuleCatalog) -> impl Iterator<Item = &str> {
    catalog.keys().filter(|key| *key != CORE)
}

/// `old` with the rules of `words`, or why these cannot be read.
fn read(catalog: &ModuleCatalog, old: &Rules, words: &[String]) -> Result<Rules, String> {
    let mut asked: BTreeMap<&str, Start> = BTreeMap::new();
    for text in words {
        let (module, word) = text
            .split_once('=')
            .ok_or("write a rule as <module>=always, <module>=default or <module>=request")?;
        if module == CORE {
            return Err("every tenant has the core module; it takes no rule".to_owned());
        }
        if !catalog.contains(module) {
            let known: Vec<&str> = modules(catalog).collect();
            return Err(format!(
                "choose rules for the application's modules only: {}",
                known.join(", ")
            ));
        }
        let rule = Start::parse(word).ok_or("the rule is always, default or request")?;
        if asked
            .insert(module, rule)
            .is_some_and(|other| other != rule)
        {
            return Err(format!("two different rules for {module}"));
        }
    }
    let rule = |module: &str| asked.get(module).copied().unwrap_or(old.start(module));
    Ok(Rules::new(
        modules(catalog).map(|module| (module.to_owned(), rule(module))),
    ))
}

/// One line for each module whose rule changes.
fn changes(catalog: &ModuleCatalog, old: &Rules, new: &Rules) -> Vec<String> {
    modules(catalog)
        .filter(|module| old.start(module) != new.start(module))
        .map(|module| {
            let (old, new) = (old.start(module).as_str(), new.start(module).as_str());
            format!("{module}: {old} -> {new}")
        })
        .collect()
}

/// The tenants that lack one of the modules `always`, whatever their status, and what they lack.
async fn lacking(
    store: &dyn TenantModuleStore,
    always: &[String],
) -> laravel::Result<Vec<(TenantId, Vec<String>)>> {
    if always.is_empty() {
        return Ok(Vec::new());
    }
    let backend = optional::<dyn TenancyBackend>()
        .await?
        .ok_or_else(|| failure("no TenancyBackend is registered, so the tenants are not known"))?;
    let mut ids = backend.tenant_ids().await.map_err(failure)?;
    ids.sort();
    let mut found = Vec::new();
    for id in ids {
        let id = TenantId::new(id).map_err(failure)?;
        // A tenant that went meanwhile lacks nothing.
        let Some(stored) = store.stored(&id).await.map_err(failure)? else {
            continue;
        };
        let stored: BTreeSet<&str> = stored.iter().map(String::as_str).collect();
        let missing: Vec<String> = always
            .iter()
            .filter(|module| !stored.contains(module.as_str()))
            .cloned()
            .collect();
        if !missing.is_empty() {
            found.push((id, missing));
        }
    }
    Ok(found)
}

/// Turns `missing` on for one tenant: what was turned on.
async fn give(
    store: &dyn TenantModuleStore,
    id: &TenantId,
    missing: Vec<String>,
    by: &str,
) -> Result<Vec<String>, String> {
    let mut added = Vec::new();
    for module in missing {
        match store.change(id, &Change::On(module), by).await {
            Ok(Some(Ok(diff))) => added.extend(diff.added),
            Ok(Some(Err(refusal))) => return Err(refusal.to_string()),
            Ok(None) => return Err("the tenant is gone".to_owned()),
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(added)
}

/// Saves `new`, written to the audit log before and after. Nothing is saved that is not recorded.
async fn save(
    store: &dyn TenantModuleStore,
    new: &Rules,
    revision: u64,
    changes: &[String],
    by: &str,
) -> laravel::Result<()> {
    #[cfg(feature = "admin-console")]
    let log = crate::admin_console::audit_log::RulesLog::open(by, changes).await?;
    #[cfg(not(feature = "admin-console"))]
    let _ = changes;
    let saved = match store.save_rules(new, by, revision).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(failure(CHANGED)),
        Err(error) => Err(failure(error)),
    };
    #[cfg(feature = "admin-console")]
    log.close(saved.is_ok()).await;
    saved
}

#[laravel::console::command]
impl ModuleRules {
    async fn handle(
        self,
        store: Inject<dyn TenantModuleStore>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let catalog = store.catalog();
        // Before the rules: a save in between then makes this revision the old one.
        let revision = store.rules_revision().await.map_err(failure)?;
        let old = store.rules().await.map_err(failure)?;
        let new = read(catalog, &old, &self.rules).map_err(failure)?;
        if self.rules.is_empty() && !self.save {
            for module in modules(catalog) {
                console.line(format!("{module}: {}", old.start(module).as_str()));
            }
            return Ok(());
        }
        let changes = changes(catalog, &old, &new);
        for line in &changes {
            console.line(line);
        }
        if changes.is_empty() {
            console.line("No rule changes.");
        }
        let mut always = new.always(catalog).map_err(failure)?;
        always.retain(|module| module != CORE);
        let lacking = lacking(&*store, &always).await?;
        if !self.save {
            for (id, missing) in &lacking {
                console.line(format!("{id}: would get {}", missing.join(", ")));
            }
            console.line("Preview: nothing was saved. Give --save to save it.");
            return Ok(());
        }
        save(&*store, &new, revision, &changes, &self.by).await?;
        console.line("The rules are saved.");
        let (all, mut failed) = (lacking.len(), 0_usize);
        for (id, missing) in lacking {
            let line = match give(&*store, &id, missing, &self.by).await {
                Ok(added) if added.is_empty() => format!("{id}: nothing to change"),
                Ok(added) => format!("{id}: turned on {}", added.join(", ")),
                Err(why) => {
                    failed += 1;
                    format!("{id}: FAILED: {why}")
                }
            };
            console.line(line);
        }
        if failed > 0 {
            return Err(failure(format!(
                "the rules are saved, but {failed} of {all} tenants did not get their modules; \
                 correct the cause and run tenant:module:rules --save again"
            )));
        }
        if all > 0 {
            console.line(
                "Next: run tenant:migrate --all, then tenant:seed for a module with a seeder.",
            );
        }
        Ok(())
    }
}

/// Registers `tenant:module:rules`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<ModuleRules>();
}

#[cfg(test)]
mod tests;
