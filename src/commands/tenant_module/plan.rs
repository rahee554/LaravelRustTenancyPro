//! Console command `tenant:module:plan`: what each tenant lacks after the module file changed.
//!
//! Without `--save` it only lists. `--save` turns on the modules that a tenant's type and the rules
//! give and that it lacks. It never turns a module off, and never migrates or seeds.

use laravel::console::{Console, clap};
use laravel::container::{Inject, Registrar};

use super::{TenantModuleStore, failure};
use crate::backend::TenancyBackend;
use crate::module_rules::{Change, Rules};
use crate::module_types::{TenantProfile, TypeOrder, TypeView, compare};
use crate::ops::pending_of;
use crate::optional::optional;
use crate::plan::{MigrationStatus, Target};
use crate::tenant::TenantId;

/// List what each tenant lacks of its type, the rules and the migrations. Lists only, unless
/// `--save` is given.
#[derive(clap::Parser)]
#[command(name = "tenant:module:plan")]
struct ModulePlan {
    /// Only this tenant.
    id: Option<String>,
    /// Turn on the missing modules. Run the migrations afterwards.
    #[arg(long)]
    save: bool,
    /// Recorded in `tenant_modules.enabled_by`.
    #[arg(long, default_value = "console")]
    by: String,
}

/// The tenant's migrations; `None` when they cannot be read.
pub(super) async fn migrations(id: &str) -> Option<MigrationStatus> {
    let backend = optional::<dyn TenancyBackend>().await.ok()??;
    pending_of(&*backend, &Target::Tenant(id.to_owned()))
        .await
        .ok()
}

/// What is not as the file says, one line each.
pub(super) fn lines(view: &TypeView, done: Option<&MigrationStatus>) -> Vec<String> {
    let mut lines = Vec::new();
    for key in &view.gone {
        lines.push(format!(
            "PROBLEM: has the module {key}, which the application no longer has; nothing can be \
             migrated until it is turned off with tenant:module:disable"
        ));
    }
    if !view.missing.is_empty() {
        lines.push(format!("Missing modules: {}", view.missing.join(", ")));
    }
    for (key, why) in &view.left_off {
        lines.push(if key == why {
            format!("Left off: {key}, turned off for this tenant")
        } else {
            format!("Left off: {key}, because it needs {why}, turned off for this tenant")
        });
    }
    match done {
        Some(status) => {
            if !status.pending.is_empty() {
                lines.push(format!("Waiting migrations: {}", status.pending.join(", ")));
            }
            if !status.orphaned.is_empty() {
                lines.push(format!(
                    "Done and not expected now (kept, never run again): {}",
                    status.orphaned.join(", ")
                ));
            }
        }
        None if view.gone.is_empty() => {
            lines.push("PROBLEM: its migrations could not be read".to_owned());
        }
        None => {}
    }
    lines
}

/// What one tenant lacks, and whether something is wrong.
struct Found {
    lines: Vec<String>,
    problem: bool,
    profile: TenantProfile,
    missing: Vec<String>,
}

/// `None` when the tenant is gone meanwhile.
async fn look(
    store: &dyn TenantModuleStore,
    rules: &Rules,
    id: &TenantId,
) -> laravel::Result<Option<Found>> {
    let Some(stored) = store.stored(id).await.map_err(failure)? else {
        return Ok(None);
    };
    let catalog = store.catalog();
    let mut profile = store.profile(id).await.map_err(failure)?;
    let mut out = Vec::new();
    if let Some(key) = &profile.type_key
        && catalog.types().get(key).is_none()
    {
        out.push(format!(
            "PROBLEM: its type {key} is no longer in the application; it keeps its modules. Give it \
             another with tenant:module:type"
        ));
        profile.type_key = None;
    }
    let view = compare(catalog, rules, &profile, &stored).map_err(failure)?;
    let done = if view.gone.is_empty() {
        migrations(id.as_str()).await
    } else {
        None
    };
    out.extend(lines(&view, done.as_ref()));
    Ok(Some(Found {
        problem: out.iter().any(|line| line.starts_with("PROBLEM")),
        lines: out,
        profile,
        missing: if view.gone.is_empty() {
            view.missing
        } else {
            // Nothing is added beside a module the application lost.
            Vec::new()
        },
    }))
}

/// Turns `found.missing` on: what was turned on.
async fn give(
    store: &dyn TenantModuleStore,
    id: &TenantId,
    found: Found,
    by: &str,
) -> Result<Vec<String>, String> {
    if let Some(type_key) = found.profile.type_key {
        let order = TypeOrder {
            type_key,
            modules: None,
            expected: Some(found.missing),
        };
        return match store.set_type(id, &order, by).await {
            Ok(Some(Ok(change))) => Ok(change.added),
            Ok(Some(Err(refusal))) => Err(refusal.to_string()),
            Ok(None) => Err("the tenant is gone".to_owned()),
            Err(error) => Err(error.to_string()),
        };
    }
    let mut added = Vec::new();
    for module in found.missing {
        match store.change(id, &Change::On(module), by).await {
            Ok(Some(Ok(diff))) => added.extend(diff.added),
            Ok(Some(Err(refusal))) => return Err(refusal.to_string()),
            Ok(None) => return Err("the tenant is gone".to_owned()),
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(added)
}

async fn ids(only: Option<&str>) -> laravel::Result<Vec<String>> {
    if let Some(id) = only {
        return Ok(vec![id.to_owned()]);
    }
    let backend = optional::<dyn TenancyBackend>()
        .await?
        .ok_or_else(|| failure("no TenancyBackend is registered, so the tenants are not known"))?;
    let mut ids = backend.tenant_ids().await.map_err(failure)?;
    ids.sort();
    Ok(ids)
}

#[laravel::console::command]
impl ModulePlan {
    async fn handle(
        self,
        store: Inject<dyn TenantModuleStore>,
        console: &mut Console,
    ) -> laravel::Result<()> {
        let rules = store.rules().await.map_err(failure)?;
        let (mut wrong, mut waiting, mut turned_on) = (0_usize, 0_usize, 0_usize);
        for id in ids(self.id.as_deref()).await? {
            let id = TenantId::new(id).map_err(failure)?;
            let Some(found) = look(&*store, &rules, &id).await? else {
                if self.id.is_some() {
                    return Err(failure(format!("unknown tenant {id}")));
                }
                continue;
            };
            if found.lines.is_empty() {
                console.line(format!("{id}: up to date"));
                continue;
            }
            console.line(format!("{id}:"));
            for line in &found.lines {
                console.line(format!("  {line}"));
            }
            wrong += usize::from(found.problem);
            if found.missing.is_empty() {
                continue;
            }
            waiting += 1;
            if !self.save {
                continue;
            }
            match give(&*store, &id, found, &self.by).await {
                Ok(added) => {
                    turned_on += 1;
                    console.line(format!("  Turned on: {}", added.join(", ")));
                }
                Err(why) => {
                    wrong += 1;
                    console.line(format!("  PROBLEM: not turned on: {why}"));
                }
            }
        }
        if !self.save && waiting > 0 {
            console.line("Nothing was changed. Give --save to turn the missing modules on.");
        }
        if turned_on > 0 {
            console.line(
                "Next: run tenant:migrate for these tenants, then tenant:seed for a module with a \
                 seeder.",
            );
        }
        if wrong > 0 {
            return Err(failure(format!(
                "{wrong} tenants have a problem, see above"
            )));
        }
        Ok(())
    }
}

/// Registers `tenant:module:plan`.
pub(super) fn register(app: &mut Registrar) {
    app.commands().add::<ModulePlan>();
}
