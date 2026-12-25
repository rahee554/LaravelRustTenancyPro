//! ERP module catalog: which modules exist, what they depend on, and which ones a tenant has enabled.
//!
//! A module is the unit of migrations, routes and visibility (see `plan/DECISIONS.md` D-001 to D-004).
//! This file is framework-independent. The `laravel` feature turns a resolved module list into a
//! framework `Migrations` set.

mod error;
mod extras;

pub use error::{ModuleError, validate_key};

use std::collections::{BTreeMap, BTreeSet};

use crate::module_rules::{Rules, Start};
use crate::module_types::TenantTypes;

/// The always-enabled module. It is added to every tenant automatically.
pub const CORE: &str = "core";

/// Declares one module: its key and the modules it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSpec {
    key: String,
    requires: Vec<String>,
    label: Option<String>,
    start: Option<Start>,
}

impl ModuleSpec {
    /// A module with no dependencies.
    pub fn new(key: impl Into<String>) -> Result<Self, ModuleError> {
        let key = key.into();
        validate_key(&key)?;
        Ok(Self {
            key,
            requires: Vec::new(),
            label: None,
            start: None,
        })
    }

    /// Adds a dependency. The dependency is checked when the catalog is built.
    pub fn requires(mut self, key: impl Into<String>) -> Result<Self, ModuleError> {
        let key = key.into();
        validate_key(&key)?;
        self.requires.push(key);
        Ok(self)
    }

    /// The module key.
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// A validated set of modules. Every dependency exists and there are no cycles.
#[derive(Debug, Clone)]
pub struct ModuleCatalog {
    specs: BTreeMap<String, Vec<String>>,
    labels: BTreeMap<String, String>,
    /// The rules written in the code; `None` when it states none.
    rules: Option<Rules>,
    types: TenantTypes,
}

impl ModuleCatalog {
    /// Builds a catalog. The core module is added if it is missing, so every tenant can have it.
    pub fn new(specs: impl IntoIterator<Item = ModuleSpec>) -> Result<Self, ModuleError> {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut labels = BTreeMap::new();
        let mut rules = Vec::new();
        for spec in specs {
            if let Some(label) = spec.label {
                labels.insert(spec.key.clone(), label);
            }
            if let Some(start) = spec.start {
                rules.push((spec.key.clone(), start));
            }
            if map.insert(spec.key.clone(), spec.requires).is_some() {
                return Err(ModuleError::DuplicateKey(spec.key));
            }
        }
        map.entry(CORE.to_owned()).or_default();

        for (module, requires) in &map {
            for dependency in requires {
                if !map.contains_key(dependency) {
                    return Err(ModuleError::UnknownDependency {
                        module: module.clone(),
                        requires: dependency.clone(),
                    });
                }
            }
        }

        let catalog = Self {
            specs: map,
            labels,
            rules: (!rules.is_empty()).then(|| Rules::new(rules)),
            types: TenantTypes::default(),
        };
        catalog.check_acyclic()?;
        Ok(catalog)
    }

    /// Whether the catalog defines this module.
    pub fn contains(&self, key: &str) -> bool {
        self.specs.contains_key(key)
    }

    /// Every module key, in sorted order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.specs.keys().map(String::as_str)
    }

    /// Expands a selection to its dependency closure and returns it in migration order: every
    /// module comes after the modules it requires. Core comes first. The order is deterministic.
    pub fn resolve<'a>(
        &self,
        requested: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<String>, ModuleError> {
        let mut order = Vec::new();
        let mut visited = BTreeSet::new();
        let mut roots: Vec<&str> = vec![CORE];
        roots.extend(requested);
        for key in roots {
            self.visit(key, &mut visited, &mut order)?;
        }
        Ok(order)
    }

    /// Refuses when an enabled module still requires `module`.
    pub fn check_can_disable(
        &self,
        module: &str,
        enabled: &TenantModules,
    ) -> Result<(), ModuleError> {
        if !self.contains(module) {
            return Err(ModuleError::UnknownModule(module.to_owned()));
        }
        for other in enabled.keys() {
            let needs_it = self
                .specs
                .get(other)
                .is_some_and(|requires| other != module && requires.iter().any(|r| r == module));
            if needs_it {
                return Err(ModuleError::StillRequired {
                    module: module.to_owned(),
                    by: other.to_owned(),
                });
            }
        }
        Ok(())
    }

    fn visit(
        &self,
        key: &str,
        visited: &mut BTreeSet<String>,
        order: &mut Vec<String>,
    ) -> Result<(), ModuleError> {
        let Some(requires) = self.specs.get(key) else {
            return Err(ModuleError::UnknownModule(key.to_owned()));
        };
        if visited.contains(key) {
            return Ok(());
        }
        visited.insert(key.to_owned());
        for dependency in requires {
            self.visit(dependency, visited, order)?;
        }
        order.push(key.to_owned());
        Ok(())
    }

    fn check_acyclic(&self) -> Result<(), ModuleError> {
        // Depth-first search with white, grey and black colours. A grey node reached again is a loop.
        #[derive(Clone, Copy, PartialEq)]
        enum Colour {
            White,
            Grey,
            Black,
        }
        fn walk<'a>(
            specs: &'a BTreeMap<String, Vec<String>>,
            key: &'a str,
            colour: &mut BTreeMap<&'a str, Colour>,
            path: &mut Vec<&'a str>,
        ) -> Result<(), ModuleError> {
            match colour.get(key).copied().unwrap_or(Colour::White) {
                Colour::Black => return Ok(()),
                Colour::Grey => {
                    let start = path.iter().position(|p| *p == key).unwrap_or(0);
                    let mut cycle: Vec<String> =
                        path[start..].iter().map(|s| (*s).to_owned()).collect();
                    cycle.push(key.to_owned());
                    return Err(ModuleError::Cycle(cycle));
                }
                Colour::White => {}
            }
            colour.insert(key, Colour::Grey);
            path.push(key);
            for dependency in specs.get(key).into_iter().flatten() {
                walk(specs, dependency, colour, path)?;
            }
            path.pop();
            colour.insert(key, Colour::Black);
            Ok(())
        }

        let mut colour = BTreeMap::new();
        for key in self.specs.keys() {
            walk(&self.specs, key, &mut colour, &mut Vec::new())?;
        }
        Ok(())
    }
}

/// The modules one tenant has enabled. Core is always present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantModules {
    enabled: BTreeSet<String>,
}

/// The same as [`TenantModules::core_only`], so a default set has core too.
impl Default for TenantModules {
    fn default() -> Self {
        Self::core_only()
    }
}

impl TenantModules {
    /// A tenant with only the core module enabled.
    pub fn core_only() -> Self {
        let mut enabled = BTreeSet::new();
        enabled.insert(CORE.to_owned());
        Self { enabled }
    }

    /// Builds the enabled set from a catalog selection. The dependency closure is added.
    pub fn from_selection<'a>(
        catalog: &ModuleCatalog,
        selection: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, ModuleError> {
        let enabled = catalog.resolve(selection)?.into_iter().collect();
        Ok(Self { enabled })
    }

    /// Whether the tenant may use this module. Routes and menus check this before they run.
    pub fn allows(&self, module: &str) -> bool {
        self.enabled.contains(module)
    }

    /// Enabled module keys, sorted.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.enabled.iter().map(String::as_str)
    }

    /// Adds a module and its dependency closure. Returns the keys that were newly enabled.
    pub fn enable(
        &mut self,
        catalog: &ModuleCatalog,
        module: &str,
    ) -> Result<Vec<String>, ModuleError> {
        let mut added = Vec::new();
        for key in catalog.resolve([module])? {
            if self.enabled.insert(key.clone()) {
                added.push(key);
            }
        }
        Ok(added)
    }

    /// Removes a module. Refuses when another enabled module still needs it. Core cannot be removed.
    pub fn disable(&mut self, catalog: &ModuleCatalog, module: &str) -> Result<bool, ModuleError> {
        if module == CORE {
            return Ok(false);
        }
        catalog.check_can_disable(module, self)?;
        Ok(self.enabled.remove(module))
    }

    /// The enabled module keys in migration order (dependencies first).
    pub fn in_migration_order(&self, catalog: &ModuleCatalog) -> Result<Vec<String>, ModuleError> {
        catalog.resolve(self.enabled.iter().map(String::as_str))
    }
}

#[cfg(test)]
mod tests;
