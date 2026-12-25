//! Which migrations a set of modules brings. Pure: names only.

use crate::modules::{ModuleCatalog, TenantModules};

/// One migration and where it belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationLine {
    /// The name the database records.
    pub name: String,
    /// Its module.
    pub module: String,
    /// Other modules that must be on too.
    pub with: Vec<String>,
}

impl MigrationLine {
    /// Whether a tenant with these modules gets it.
    pub fn runs_for(&self, on: &TenantModules) -> bool {
        self.lacking(on).is_empty()
    }

    /// The modules that must still be turned on before it runs.
    pub fn lacking(&self, on: &TenantModules) -> Vec<&str> {
        std::iter::once(&self.module)
            .chain(&self.with)
            .map(String::as_str)
            .filter(|module| !on.allows(module))
            .collect()
    }
}

/// The lines a tenant with these modules gets, in the order they run.
pub fn select<'a>(lines: &'a [MigrationLine], on: &TenantModules) -> Vec<&'a MigrationLine> {
    lines.iter().filter(|line| line.runs_for(on)).collect()
}

/// What is allowed and still worth a look: a module whose first migration runs before the first one
/// of a module it needs. That is right when the need came later, and wrong when the migration
/// uses a table of that module.
pub fn notes(catalog: &ModuleCatalog, lines: &[MigrationLine]) -> Vec<String> {
    let first = |module: &str| lines.iter().find(|line| line.module == module);
    let mut notes = Vec::new();
    for module in catalog.keys() {
        for need in catalog.direct_needs(module) {
            if let (Some(own), Some(other)) = (first(module), first(need))
                && own.name < other.name
            {
                notes.push(format!(
                    "module `{module}` needs `{need}`, but its migration `{}` runs before `{}`; it \
                     must not use a table of `{need}`",
                    own.name, other.name
                ));
            }
        }
    }
    notes
}
