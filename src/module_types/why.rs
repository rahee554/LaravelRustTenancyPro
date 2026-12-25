//! Why a tenant has a module.

use super::TenantType;
use crate::module_rules::{Rules, Start};
use crate::modules::{CORE, ModuleCatalog, TenantModules};

/// Why a module is on, or would be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// Core.
    Core,
    /// Its rule: every tenant has it.
    EveryTenant,
    /// The tenant's type names it.
    Type,
    /// Another module that is on needs it.
    NeededBy(String),
    /// Turned on for this tenant.
    Own,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Core => f.write_str("every tenant has it"),
            Self::EveryTenant => f.write_str("rule: every tenant"),
            Self::Type => f.write_str("from its type"),
            Self::NeededBy(other) => write!(f, "needed by {other}"),
            Self::Own => f.write_str("turned on for this tenant"),
        }
    }
}

/// Why `module` is on for a tenant with this type and these modules.
pub fn why(
    catalog: &ModuleCatalog,
    rules: &Rules,
    type_key: Option<&str>,
    on: &TenantModules,
    module: &str,
) -> Why {
    if module == CORE {
        return Why::Core;
    }
    if rules.start(module) == Start::Always {
        return Why::EveryTenant;
    }
    let names = |t: &TenantType| t.modules.iter().any(|key| key == module);
    if type_key
        .and_then(|key| catalog.types().get(key))
        .is_some_and(names)
    {
        return Why::Type;
    }
    on.keys()
        .find(|other| {
            catalog
                .direct_needs(other)
                .iter()
                .any(|need| need == module)
        })
        .map_or(Why::Own, |other| Why::NeededBy(other.to_owned()))
}
