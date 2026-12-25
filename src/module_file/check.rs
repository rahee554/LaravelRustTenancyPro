//! The checks of the file on its own: names, needs, rules and types.

use std::collections::BTreeSet;

use super::ModuleFileError;
use super::read::{FileText, MigrationText, ModuleText, TypeText};
use crate::module_rules::Start;
use crate::module_types::{TenantType, TenantTypes};
use crate::modules::{CORE, ModuleCatalog, ModuleError, ModuleSpec, validate_key};

/// Longest label, in characters.
const LABEL: usize = 60;

/// The file without a contradiction in itself. Migrations and seeders are still names.
#[derive(Debug)]
pub(super) struct Checked {
    pub(super) catalog: ModuleCatalog,
    /// Each module with its migrations, as written.
    pub(super) migrations: Vec<(String, Vec<MigrationText>)>,
    /// Each module with its seeders.
    pub(super) seeders: Vec<(String, Vec<String>)>,
}

type Outcome<T> = Result<T, ModuleFileError>;

fn wrong<T>(text: impl Into<String>) -> Outcome<T> {
    Err(ModuleFileError::new(text))
}

fn key(place: &str, key: &str) -> Outcome<()> {
    if validate_key(key).is_ok() {
        return Ok(());
    }
    wrong(format!(
        "{place} `{}`: use small letters, digits, `_` and `-`, at most 64, and start with a letter \
         or digit",
        key.escape_debug()
    ))
}

fn label(place: &str, text: Option<&str>) -> Outcome<()> {
    let Some(text) = text else {
        return Ok(());
    };
    let fits = !text.trim().is_empty()
        && text.trim() == text
        && text.chars().count() <= LABEL
        && !text.chars().any(char::is_control);
    if fits {
        return Ok(());
    }
    wrong(format!(
        "{place}: `label` must be 1 to {LABEL} characters on one line, without spaces around it; \
         or leave it out"
    ))
}

/// Each of `names` is a module of the file and stands in the list once.
fn modules(place: &str, names: &[String], all: &BTreeSet<&str>) -> Outcome<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        if !all.contains(name.as_str()) {
            let known: Vec<&str> = all.iter().copied().collect();
            return wrong(format!(
                "{place} names the module `{}`, which is not in the file; add it to `modules`, or \
                 write one of: {}",
                name.escape_debug(),
                known.join(", ")
            ));
        }
        if !seen.insert(name) {
            return wrong(format!("{place} names `{name}` twice; write it once"));
        }
    }
    Ok(())
}

fn spec(name: &str, text: &ModuleText, all: &BTreeSet<&str>) -> Outcome<ModuleSpec> {
    let place = format!("module `{name}`");
    label(&place, text.label.as_deref())?;
    modules(&format!("{place}: `needs`"), &text.needs, all)?;
    let internal = |error: ModuleError| ModuleFileError::new(format!("{place}: {error}"));
    let mut spec = ModuleSpec::new(name).map_err(internal)?;
    if name == CORE && (text.rule.is_some() || !text.needs.is_empty()) {
        return wrong("module `core`: every tenant has it, so leave out `rule` and `needs`");
    }
    for need in &text.needs {
        spec = spec.requires(need).map_err(internal)?;
    }
    if let Some(label) = &text.label {
        spec = spec.label(label);
    }
    if let Some(word) = &text.rule {
        let Some(rule) = Start::parse(word) else {
            return wrong(format!(
                "{place}: `rule` is `{}`; write \"always\" (every tenant), \"default\" (ticked for \
                 a new tenant) or \"request\" (only when asked for)",
                word.escape_debug()
            ));
        };
        spec = spec.start(rule);
    }
    for migration in &text.migrations {
        let place = format!(
            "{place}: migration `{}`: `with`",
            migration.name.escape_debug()
        );
        modules(&place, &migration.with, all)?;
        if let Some(own) = migration.with.iter().find(|w| *w == name || *w == CORE) {
            return wrong(format!(
                "{place} names `{own}`, which is always on where this migration runs; leave it out"
            ));
        }
    }
    Ok(spec)
}

fn tenant_type(name: &str, text: TypeText, all: &BTreeSet<&str>) -> Outcome<TenantType> {
    key("the name of the tenant type", name)?;
    let place = format!("tenant type `{name}`");
    label(&place, text.label.as_deref())?;
    modules(&format!("{place}: `modules`"), &text.modules, all)?;
    if text.modules.iter().any(|module| module == CORE) {
        return wrong(format!(
            "{place}: every tenant has `core`, so leave it out of `modules`"
        ));
    }
    let tenant_type = TenantType::new(text.modules);
    Ok(match text.label {
        Some(label) => tenant_type.label(label),
        None => tenant_type,
    })
}

pub(super) fn check(file: FileText) -> Outcome<Checked> {
    for (name, _) in &file.modules.0 {
        key("the name of the module", name)?;
    }
    let mut all: BTreeSet<&str> = file
        .modules
        .0
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    all.insert(CORE);
    let mut specs = Vec::new();
    for (name, text) in &file.modules.0 {
        specs.push(spec(name, text, &all)?);
    }
    let mut types = Vec::new();
    for (name, text) in file.tenant_types.0 {
        let checked = tenant_type(&name, text, &all)?;
        types.push((name, checked));
    }
    let catalog = ModuleCatalog::new(specs)
        .and_then(|catalog| catalog.with_types(TenantTypes::new(types)?))
        .map_err(|error| match error {
            ModuleError::Cycle(circle) => ModuleFileError::new(format!(
                "`needs` goes in a circle: {}; take one of them out",
                circle.join(" -> ")
            )),
            other => ModuleFileError::new(other.to_string()),
        })?
        .with_own_rules();
    let mut checked = Checked {
        catalog,
        migrations: Vec::new(),
        seeders: Vec::new(),
    };
    for (name, text) in file.modules.0 {
        checked.migrations.push((name.clone(), text.migrations));
        checked.seeders.push((name, text.seeders));
    }
    Ok(checked)
}
