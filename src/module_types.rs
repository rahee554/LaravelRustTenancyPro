//! Types of tenant: which modules a kind of tenant gets, what one tenant has more or less than its
//! type, and what a change of type adds. Pure: no database.
//!
//! A module turned off for one tenant is an exception. It wins over the type, also for the modules
//! that need it, and stays until somebody turns the module on again. The rule "every tenant" wins
//! over an exception. Nothing here ever turns a module off by itself.

mod why;

use std::collections::{BTreeMap, BTreeSet};

use crate::module_rules::{Refusal, Rules};
use crate::modules::{CORE, ModuleCatalog, ModuleError, TenantModules, validate_key};

pub use why::{Why, why};

/// One type of tenant.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TenantType {
    label: Option<String>,
    modules: Vec<String>,
}

impl TenantType {
    /// A type whose tenants get `modules` and what these need.
    pub fn new(modules: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            label: None,
            modules: modules.into_iter().map(Into::into).collect(),
        }
    }

    /// The name people read, in place of the key.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The modules it names.
    pub fn modules(&self) -> &[String] {
        &self.modules
    }
}

/// The types of tenant, by key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TenantTypes(BTreeMap<String, TenantType>);

impl TenantTypes {
    /// These types. A key follows the rule of module keys and may stand here once.
    pub fn new(
        types: impl IntoIterator<Item = (impl Into<String>, TenantType)>,
    ) -> Result<Self, ModuleError> {
        let mut all = BTreeMap::new();
        for (key, tenant_type) in types {
            let key = key.into();
            validate_key(&key)?;
            if all.insert(key.clone(), tenant_type).is_some() {
                return Err(ModuleError::DuplicateKey(key));
            }
        }
        Ok(Self(all))
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The type with this key.
    pub fn get(&self, key: &str) -> Option<&TenantType> {
        self.0.get(key)
    }

    /// Every key and type, sorted by key.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &TenantType)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// The type's label, or its key when it has none.
    pub fn label<'a>(&'a self, key: &'a str) -> &'a str {
        self.get(key)
            .and_then(|t| t.label.as_deref())
            .unwrap_or(key)
    }
}

/// What the central database keeps of one tenant beside its modules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TenantProfile {
    /// The key of its type.
    pub type_key: Option<String>,
    /// Modules somebody turned off for this tenant.
    pub off: BTreeSet<String>,
}

/// A tenant's modules beside what its type and the rules give. Core is never listed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeView {
    /// Given and not on, in migration order.
    pub missing: Vec<String>,
    /// Given but left off, each with the turned-off module that is the reason (often itself).
    pub left_off: Vec<(String, String)>,
    /// On, but not from the type or a rule, sorted by key. Empty for a tenant without a type.
    pub extra: Vec<String>,
    /// On, but no longer in the catalog.
    pub gone: Vec<String>,
}

/// What is asked for a tenant's type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeOrder {
    /// The key of the type.
    pub type_key: String,
    /// For a new tenant: exactly these modules (with what they need and the "every tenant" ones). What
    /// the type gives beyond them becomes an exception. `None` takes the type as it is.
    pub modules: Option<Vec<String>>,
    /// What the shown plan would add. A change that would add anything else is refused.
    pub expected: Option<Vec<String>>,
}

/// The rows a change of type writes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeChange {
    /// Modules turned on, in migration order.
    pub added: Vec<String>,
    /// New exceptions.
    pub turned_off: Vec<String>,
    /// Exceptions that end, because the module is chosen now.
    pub lifted: Vec<String>,
}

fn strs(items: &[String]) -> impl Iterator<Item = &str> {
    items.iter().map(String::as_str)
}

fn known<'a>(catalog: &ModuleCatalog, stored: &'a [String]) -> (Vec<&'a str>, Vec<String>) {
    let (known, gone): (Vec<&str>, Vec<&str>) = strs(stored).partition(|key| catalog.contains(key));
    (known, gone.into_iter().map(str::to_owned).collect())
}

/// What the type gives with what that needs, without the rules, in migration order.
pub fn given(catalog: &ModuleCatalog, type_key: &str) -> Result<Vec<String>, Refusal> {
    let tenant_type = catalog
        .types()
        .get(type_key)
        .ok_or_else(|| Refusal::UnknownType(type_key.to_owned()))?;
    let mut all = catalog.resolve(strs(tenant_type.modules()))?;
    all.retain(|key| key != CORE);
    Ok(all)
}

/// Compares what a tenant has with what its type and the rules give it.
pub fn compare(
    catalog: &ModuleCatalog,
    rules: &Rules,
    profile: &TenantProfile,
    stored: &[String],
) -> Result<TypeView, Refusal> {
    let always: BTreeSet<String> = rules.always(catalog)?.into_iter().collect();
    let of_type = match &profile.type_key {
        Some(key) => given(catalog, key)?,
        None => Vec::new(),
    };
    let (stored, gone) = known(catalog, stored);
    // A module is on together with what it needs, also when a row is missing.
    let on = TenantModules::from_selection(catalog, stored.iter().copied())?;
    let mut view = TypeView {
        gone,
        ..TypeView::default()
    };
    for key in catalog.resolve(always.iter().chain(&of_type).map(String::as_str))? {
        if key == CORE || stored.contains(&key.as_str()) {
            continue;
        }
        let reason = |need: &String| profile.off.contains(need) && !always.contains(need);
        let blocking = if always.contains(&key) {
            None
        } else {
            std::iter::once(key.clone())
                .chain(catalog.all_needs(&key))
                .find(reason)
        };
        match blocking {
            Some(why) => view.left_off.push((key, why)),
            None => view.missing.push(key),
        }
    }
    if profile.type_key.is_some() {
        view.extra = on
            .keys()
            .filter(|key| *key != CORE && !always.contains(*key))
            .filter(|key| !of_type.iter().any(|given| given == key))
            .map(str::to_owned)
            .collect();
    }
    Ok(view)
}

/// The rows that give a tenant its type. It only turns modules on.
pub fn decide_type(
    catalog: &ModuleCatalog,
    rules: &Rules,
    profile: &TenantProfile,
    stored: &[String],
    order: &TypeOrder,
) -> Result<TypeChange, Refusal> {
    let of_type = given(catalog, &order.type_key)?;
    let (_, gone) = known(catalog, stored);
    if let Some(gone) = gone.into_iter().next() {
        // As for turning one module on: nothing is added beside a module the code lost.
        return Err(ModuleError::UnknownModule(gone).into());
    }
    let change = match &order.modules {
        None => {
            let wanted = TenantProfile {
                type_key: Some(order.type_key.clone()),
                off: profile.off.clone(),
            };
            TypeChange {
                added: compare(catalog, rules, &wanted, stored)?.missing,
                ..TypeChange::default()
            }
        }
        Some(chosen) => {
            let mut wanted = chosen.clone();
            wanted.extend(rules.always(catalog)?);
            let mut wanted = catalog.resolve(strs(&wanted))?;
            wanted.retain(|key| key != CORE);
            TypeChange {
                turned_off: of_type
                    .into_iter()
                    .filter(|key| !wanted.contains(key) && !stored.contains(key))
                    .collect(),
                lifted: wanted
                    .iter()
                    .filter(|key| profile.off.contains(*key))
                    .cloned()
                    .collect(),
                added: wanted
                    .into_iter()
                    .filter(|key| !stored.contains(key))
                    .collect(),
            }
        }
    };
    match &order.expected {
        Some(expected) if *expected != change.added => Err(Refusal::PlanChanged),
        _ => Ok(change),
    }
}

#[cfg(test)]
mod tests;
