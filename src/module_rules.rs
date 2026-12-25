//! Which modules a tenant starts with, and what turning one on or off changes. Pure: no database.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::modules::{CORE, ModuleCatalog, ModuleError, TenantModules};

/// The rule of one module for tenants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Every tenant has it; it cannot be turned off.
    Always,
    /// Ticked for a new tenant; it can be changed.
    Default,
    /// Only when somebody asks for it.
    OnRequest,
}

impl Start {
    /// The stored word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Default => "default",
            Self::OnRequest => "request",
        }
    }

    /// The rule of a stored word.
    pub fn parse(word: &str) -> Option<Self> {
        [Self::Always, Self::Default, Self::OnRequest]
            .into_iter()
            .find(|rule| rule.as_str() == word)
    }
}

/// The stored rules. A module without one is [`Start::OnRequest`]; core is always on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules(BTreeMap<String, Start>);

impl Rules {
    /// Rules of these modules. Core and `OnRequest` are not kept.
    pub fn new(rules: impl IntoIterator<Item = (String, Start)>) -> Self {
        let kept = rules
            .into_iter()
            .filter(|(module, rule)| module != CORE && *rule != Start::OnRequest);
        Self(kept.collect())
    }

    /// The rule of one module.
    pub fn start(&self, module: &str) -> Start {
        if module == CORE {
            return Start::Always;
        }
        self.0.get(module).copied().unwrap_or(Start::OnRequest)
    }

    /// The kept rules.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Start)> {
        self.0.iter().map(|(module, rule)| (module.as_str(), *rule))
    }

    /// The modules every tenant has, with what they need, in migration order (core first).
    pub fn always(&self, catalog: &ModuleCatalog) -> Result<Vec<String>, ModuleError> {
        catalog.resolve(self.of(catalog, |rule| rule == Start::Always))
    }

    /// The modules ticked for a new tenant, with what they need, in migration order.
    pub fn preselected(&self, catalog: &ModuleCatalog) -> Result<Vec<String>, ModuleError> {
        catalog.resolve(self.of(catalog, |rule| rule != Start::OnRequest))
    }

    /// Stored keys the catalog still has. A rule of a removed module is ignored.
    fn of<'a>(&'a self, catalog: &ModuleCatalog, wanted: fn(Start) -> bool) -> Vec<&'a str> {
        self.iter()
            .filter(|(module, rule)| wanted(*rule) && catalog.contains(module))
            .map(|(module, _)| module)
            .collect()
    }
}

/// The modules to store for a new tenant: `chosen` (the ticked set when `None`) with what every
/// tenant has and what these need, in migration order. Core is not stored.
pub fn for_new(
    catalog: &ModuleCatalog,
    rules: &Rules,
    chosen: Option<&[String]>,
) -> Result<Vec<String>, ModuleError> {
    let mut wanted = match chosen {
        Some(chosen) => chosen.to_vec(),
        None => rules.preselected(catalog)?,
    };
    wanted.extend(rules.always(catalog)?);
    let mut all = catalog.resolve(wanted.iter().map(String::as_str))?;
    all.retain(|module| module != CORE);
    Ok(all)
}

/// What is asked for one tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Turn the module on, with what it needs.
    On(String),
    /// Turn the module off. Its tables and data stay.
    Off(String),
}

/// The rows that change. `added` is in migration order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    /// Rows to store.
    pub added: Vec<String>,
    /// Rows to delete.
    pub removed: Vec<String>,
}

/// Why a change is not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The catalog's rules.
    Module(ModuleError),
    /// Core was asked to be turned off.
    Core,
    /// The module is for every tenant.
    ForEveryTenant(String),
    /// The application has no such type of tenant.
    UnknownType(String),
    /// The change would no longer do what the plan showed.
    PlanChanged,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Module(error) => error.fmt(f),
            Self::Core => f.write_str("the core module cannot be disabled"),
            Self::ForEveryTenant(module) => {
                write!(f, "`{module}` is for every tenant and cannot be turned off")
            }
            Self::UnknownType(key) => {
                write!(f, "there is no tenant type `{}`", key.escape_debug())
            }
            Self::PlanChanged => f.write_str(
                "the tenant's modules or the rules changed since the plan was shown; look at the \
                 new plan",
            ),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<ModuleError> for Refusal {
    fn from(error: ModuleError) -> Self {
        Self::Module(error)
    }
}

/// The rows `change` adds or removes for a tenant whose rows are `stored`.
pub fn decide(
    catalog: &ModuleCatalog,
    stored: &[String],
    rules: &Rules,
    change: &Change,
) -> Result<Diff, Refusal> {
    let mut diff = Diff::default();
    match change {
        Change::On(module) => {
            // A stored key the code no longer has fails here: nothing is added beside it.
            let mut enabled =
                TenantModules::from_selection(catalog, stored.iter().map(String::as_str))?;
            diff.added = enabled.enable(catalog, module)?;
        }
        Change::Off(module) => {
            if module == CORE {
                return Err(Refusal::Core);
            }
            if !catalog.contains(module) {
                // A row of a module the code dropped may be cleared.
                if stored.contains(module) {
                    diff.removed.push(module.clone());
                    return Ok(diff);
                }
                return Err(ModuleError::UnknownModule(module.clone()).into());
            }
            if rules.always(catalog)?.contains(module) {
                return Err(Refusal::ForEveryTenant(module.clone()));
            }
            let known: BTreeSet<&str> = stored
                .iter()
                .map(String::as_str)
                .filter(|key| catalog.contains(key))
                .collect();
            let mut enabled = TenantModules::from_selection(catalog, known)?;
            if enabled.disable(catalog, module)? {
                diff.removed.push(module.clone());
            }
        }
    }
    Ok(diff)
}

/// One row of the seed ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedRecord {
    /// The tenant id.
    pub tenant: String,
    /// The module whose default data was added.
    pub module: String,
    /// When, as the central database holds it; `None` when it cannot be read.
    pub at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::ModuleSpec;

    fn catalog() -> ModuleCatalog {
        let spec = |key: &str| ModuleSpec::new(key).unwrap();
        ModuleCatalog::new([
            spec("stock"),
            spec("sales").requires("stock").unwrap(),
            spec("extra"),
        ])
        .unwrap()
    }

    fn keys(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn rules(items: &[(&str, Start)]) -> Rules {
        Rules::new(
            items
                .iter()
                .map(|(module, rule)| ((*module).to_owned(), *rule)),
        )
    }

    #[test]
    fn a_cycle_is_no_catalog() {
        let spec = |key: &str, needs: &str| ModuleSpec::new(key).unwrap().requires(needs).unwrap();
        let cycle = ModuleCatalog::new([spec("a", "b"), spec("b", "c"), spec("c", "a")]);
        assert!(matches!(cycle, Err(ModuleError::Cycle(_))), "{cycle:?}");
    }

    #[test]
    fn what_is_needed_is_added_first_and_keeps_its_module() {
        let none = Rules::default();
        let on = decide(&catalog(), &[], &none, &Change::On("sales".into())).unwrap();
        assert_eq!(on.added, ["stock", "sales"]);
        let off = decide(&catalog(), &on.added, &none, &Change::Off("stock".into()));
        assert!(matches!(
            off,
            Err(Refusal::Module(ModuleError::StillRequired { .. }))
        ));
    }

    #[test]
    fn a_module_for_every_tenant_and_what_it_needs_stay_on() {
        let rules = rules(&[("sales", Start::Always)]);
        let stored = keys(&["stock", "sales"]);
        for module in ["sales", "stock"] {
            let off = decide(&catalog(), &stored, &rules, &Change::Off(module.into()));
            assert_eq!(off, Err(Refusal::ForEveryTenant(module.into())));
        }
    }

    #[test]
    fn a_new_tenant_gets_the_ticked_set_or_its_choice_and_always_the_must_haves() {
        let rules = rules(&[("sales", Start::Default), ("extra", Start::Always)]);
        let ticked = for_new(&catalog(), &rules, None).unwrap();
        assert_eq!(ticked.len(), 3, "{ticked:?}");
        let none = for_new(&catalog(), &rules, Some(&[])).unwrap();
        assert_eq!(none, ["extra"]);
    }

    #[test]
    fn hostile_keys_change_nothing() {
        let big = "x".repeat(200);
        for key in ["", "../core", "Sales", "a b", "sales;--", "core\0", &big] {
            for change in [Change::On(key.to_owned()), Change::Off(key.to_owned())] {
                let result = decide(&catalog(), &[], &Rules::default(), &change);
                assert!(result.is_err(), "{key:?}");
            }
        }
    }

    #[test]
    fn a_row_of_a_dropped_module_can_be_cleared_but_nothing_added_beside_it() {
        let stored = keys(&["gone"]);
        let none = Rules::default();
        assert!(decide(&catalog(), &stored, &none, &Change::On("extra".into())).is_err());
        let off = decide(&catalog(), &stored, &none, &Change::Off("gone".into())).unwrap();
        assert_eq!(off.removed, ["gone"]);
    }
}
