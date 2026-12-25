//! What a catalog says beside keys and needs: labels, the rules written in the code, and the
//! types of tenant.

use super::{CORE, ModuleCatalog, ModuleError, ModuleSpec};
use crate::module_rules::{Rules, Start};
use crate::module_types::TenantTypes;

impl ModuleSpec {
    /// The name people read, in place of the key.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The module's rule for tenants. One saved in the console wins over it.
    #[must_use]
    pub fn start(mut self, start: Start) -> Self {
        self.start = Some(start);
        self
    }
}

impl ModuleCatalog {
    /// Adds the types of tenant. A type may only name modules of this catalog.
    pub fn with_types(mut self, types: TenantTypes) -> Result<Self, ModuleError> {
        for (_, tenant_type) in types.iter() {
            if let Some(unknown) = tenant_type.modules().iter().find(|m| !self.contains(m)) {
                return Err(ModuleError::UnknownModule(unknown.clone()));
            }
        }
        self.types = types;
        Ok(self)
    }

    /// The module's label, or its key when it has none.
    pub fn label<'a>(&'a self, key: &'a str) -> &'a str {
        self.labels.get(key).map_or(key, String::as_str)
    }

    /// The rules written in the code, before any change in the console; `None` when it states none.
    pub fn own_rules(&self) -> Option<&Rules> {
        self.rules.as_ref()
    }

    /// The module file states a rule for every module: one it leaves out is "only on request".
    #[cfg(feature = "laravel")]
    pub(crate) fn with_own_rules(mut self) -> Self {
        self.rules.get_or_insert_with(Rules::default);
        self
    }

    /// The types of tenant.
    pub fn types(&self) -> &TenantTypes {
        &self.types
    }

    /// What `module` needs by its own words, without what those need.
    pub fn direct_needs(&self, module: &str) -> &[String] {
        self.specs.get(module).map_or(&[], Vec::as_slice)
    }

    /// Everything `module` needs, directly or not, without core. Empty for an unknown module.
    pub fn all_needs(&self, module: &str) -> Vec<String> {
        let mut needs = self.resolve([module]).unwrap_or_default();
        needs.retain(|key| key != module && key != CORE);
        needs
    }
}
