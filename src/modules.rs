//! ERP module catalog: which modules exist, what they depend on, and which ones a tenant has enabled.
//!
//! A module is the unit of migrations, routes and visibility (see `plan/DECISIONS.md` D-001 to D-004).
//! This file is framework-independent. The `laravel` feature turns a resolved module list into a
//! framework `Migrations` set.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The always-enabled module. It is added to every tenant automatically.
pub const CORE: &str = "core";

/// Why a module catalog or a module selection was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleError {
    /// The key does not match `[a-z0-9][a-z0-9_-]{0,63}`.
    InvalidKey(String),
    /// Two specs use the same key.
    DuplicateKey(String),
    /// A module requires a module that is not in the catalog.
    UnknownDependency {
        /// The module that declares the dependency.
        module: String,
        /// The missing dependency.
        requires: String,
    },
    /// The dependencies form a loop. The list is the cycle, in order.
    Cycle(Vec<String>),
    /// A tenant asked for a module the catalog does not know.
    UnknownModule(String),
    /// A module is being disabled while another enabled module still needs it.
    StillRequired {
        /// The module that was asked to be disabled.
        module: String,
        /// The enabled module that still depends on it.
        by: String,
    },
}

impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey(key) => write!(
                f,
                "invalid module key `{key}`: use [a-z0-9][a-z0-9_-]{{0,63}}"
            ),
            Self::DuplicateKey(key) => write!(f, "module `{key}` is defined more than once"),
            Self::UnknownDependency { module, requires } => {
                write!(
                    f,
                    "module `{module}` requires `{requires}`, which is not in the catalog"
                )
            }
            Self::Cycle(cycle) => write!(f, "module dependency cycle: {}", cycle.join(" -> ")),
            Self::UnknownModule(key) => write!(f, "unknown module `{key}`"),
            Self::StillRequired { module, by } => {
                write!(
                    f,
                    "cannot disable `{module}`: enabled module `{by}` requires it"
                )
            }
        }
    }
}

impl std::error::Error for ModuleError {}

/// Checks a module key against the documented format.
pub fn validate_key(key: &str) -> Result<(), ModuleError> {
    let valid = !key.is_empty()
        && key.len() <= 64
        && key.as_bytes()[0].is_ascii_alphanumeric()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if valid {
        Ok(())
    } else {
        Err(ModuleError::InvalidKey(key.to_owned()))
    }
}

/// Declares one module: its key and the modules it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSpec {
    key: String,
    requires: Vec<String>,
}

impl ModuleSpec {
    /// A module with no dependencies.
    pub fn new(key: impl Into<String>) -> Result<Self, ModuleError> {
        let key = key.into();
        validate_key(&key)?;
        Ok(Self {
            key,
            requires: Vec::new(),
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
}

impl ModuleCatalog {
    /// Builds a catalog. The core module is added if it is missing, so every tenant can have it.
    pub fn new(specs: impl IntoIterator<Item = ModuleSpec>) -> Result<Self, ModuleError> {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for spec in specs {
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

        let catalog = Self { specs: map };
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
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TenantModules {
    enabled: BTreeSet<String>,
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
mod tests {
    use super::*;

    fn spec(key: &str, requires: &[&str]) -> ModuleSpec {
        let mut s = ModuleSpec::new(key).unwrap();
        for r in requires {
            s = s.requires(*r).unwrap();
        }
        s
    }

    fn erp() -> ModuleCatalog {
        ModuleCatalog::new([
            spec("inventory", &[]),
            spec("sales", &["inventory"]),
            spec("pos", &["sales"]),
            spec("serials", &["inventory"]),
            spec("clothing-sizes", &["inventory"]),
            spec("accounting", &[]),
        ])
        .unwrap()
    }

    #[test]
    fn core_is_added_automatically() {
        let catalog = ModuleCatalog::new([spec("inventory", &[])]).unwrap();
        assert!(catalog.contains(CORE));
    }

    #[test]
    fn rejects_bad_keys() {
        assert!(ModuleSpec::new("").is_err());
        assert!(ModuleSpec::new("Sales").is_err());
        assert!(ModuleSpec::new("-sales").is_err());
        assert!(ModuleSpec::new("sales.orders").is_err());
        assert!(ModuleSpec::new("a".repeat(65)).is_err());
        assert!(ModuleSpec::new("sales_v2-x").is_ok());
    }

    #[test]
    fn rejects_duplicates_and_unknown_dependencies() {
        let dup = ModuleCatalog::new([spec("sales", &[]), spec("sales", &[])]);
        assert_eq!(dup.unwrap_err(), ModuleError::DuplicateKey("sales".into()));

        let missing = ModuleCatalog::new([spec("sales", &["inventory"])]);
        assert_eq!(
            missing.unwrap_err(),
            ModuleError::UnknownDependency {
                module: "sales".into(),
                requires: "inventory".into()
            }
        );
    }

    #[test]
    fn rejects_cycles_with_the_loop_in_the_message() {
        let err = ModuleCatalog::new([spec("a", &["b"]), spec("b", &["c"]), spec("c", &["a"])])
            .unwrap_err();
        match err {
            ModuleError::Cycle(cycle) => {
                assert_eq!(cycle.first(), cycle.last());
                assert!(cycle.len() >= 3);
            }
            other => panic!("expected cycle, got {other:?}"),
        }
    }

    #[test]
    fn resolve_pulls_dependencies_in_order() {
        let catalog = erp();
        let order = catalog.resolve(["pos"]).unwrap();
        assert_eq!(order, vec!["core", "inventory", "sales", "pos"]);
    }

    #[test]
    fn clothing_store_never_sees_electronics_modules() {
        let catalog = erp();
        let clothing = TenantModules::from_selection(&catalog, ["clothing-sizes", "pos"]).unwrap();
        assert!(clothing.allows("clothing-sizes"));
        assert!(clothing.allows("pos"));
        assert!(
            !clothing.allows("serials"),
            "electronics-only module must stay hidden"
        );
        assert!(!clothing.allows("accounting"));
    }

    #[test]
    fn electronics_store_gets_serials_not_sizes() {
        let catalog = erp();
        let electronics = TenantModules::from_selection(&catalog, ["serials"]).unwrap();
        assert!(electronics.allows("serials"));
        assert!(!electronics.allows("clothing-sizes"));
        assert!(!electronics.allows("pos"));
    }

    #[test]
    fn unknown_module_is_rejected_not_ignored() {
        let catalog = erp();
        let err = TenantModules::from_selection(&catalog, ["payroll"]).unwrap_err();
        assert_eq!(err, ModuleError::UnknownModule("payroll".into()));
    }

    #[test]
    fn enable_adds_closure_and_reports_only_new_keys() {
        let catalog = erp();
        let mut tenant = TenantModules::core_only();
        let added = tenant.enable(&catalog, "pos").unwrap();
        assert_eq!(added, vec!["inventory", "sales", "pos"]);
        let again = tenant.enable(&catalog, "pos").unwrap();
        assert!(again.is_empty(), "already enabled: nothing new to migrate");
    }

    #[test]
    fn cannot_disable_module_still_needed() {
        let catalog = erp();
        let mut tenant = TenantModules::from_selection(&catalog, ["pos"]).unwrap();
        let err = tenant.disable(&catalog, "sales").unwrap_err();
        assert_eq!(
            err,
            ModuleError::StillRequired {
                module: "sales".into(),
                by: "pos".into()
            }
        );
        assert!(
            tenant.allows("sales"),
            "failed disable must not change the set"
        );
    }

    #[test]
    fn disable_leaf_module_and_core_is_protected() {
        let catalog = erp();
        let mut tenant = TenantModules::from_selection(&catalog, ["pos"]).unwrap();
        assert!(tenant.disable(&catalog, "pos").unwrap());
        assert!(!tenant.allows("pos"));
        assert!(!tenant.disable(&catalog, CORE).unwrap());
        assert!(tenant.allows(CORE));
    }

    #[test]
    fn migration_order_is_stable_for_the_same_set() {
        let catalog = erp();
        let a = TenantModules::from_selection(&catalog, ["pos", "serials"]).unwrap();
        let b = TenantModules::from_selection(&catalog, ["serials", "pos"]).unwrap();
        assert_eq!(
            a.in_migration_order(&catalog).unwrap(),
            b.in_migration_order(&catalog).unwrap()
        );
    }
}
