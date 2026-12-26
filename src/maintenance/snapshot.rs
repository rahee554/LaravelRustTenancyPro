//! Every maintenance entry at one moment, as the request path reads it.

use std::collections::BTreeMap;

use super::{MaintenanceScope, MaintenanceState};
use crate::tenant::TenantId;

/// The maintenance table at one moment. Small: one entry per scope in maintenance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MaintenanceSnapshot {
    entries: BTreeMap<MaintenanceScope, MaintenanceState>,
    /// Tenants whose database changed lately ([`crate::moves`]), each with a text per change.
    moved: BTreeMap<String, String>,
}

impl MaintenanceSnapshot {
    /// A snapshot of `entries`. A later entry for the same scope replaces an earlier one.
    pub fn from_entries(
        entries: impl IntoIterator<Item = (MaintenanceScope, MaintenanceState)>,
    ) -> Self {
        Self {
            entries: entries.into_iter().collect(),
            moved: BTreeMap::new(),
        }
    }

    /// The same entries, with the tenants that moved lately.
    #[cfg(feature = "laravel")]
    pub(crate) fn with_moved(mut self, moved: BTreeMap<String, String>) -> Self {
        self.moved = moved;
        self
    }

    /// A text that is new for every move of tenant `id` to another database.
    #[cfg(feature = "laravel")]
    pub(crate) fn moved(&self, id: &TenantId) -> Option<&str> {
        self.moved.get(id.as_str()).map(String::as_str)
    }

    /// The entry of exactly `scope`, if it is in maintenance.
    pub fn get(&self, scope: &MaintenanceScope) -> Option<&MaintenanceState> {
        self.entries.get(scope)
    }

    /// Whether tenant `id`'s requests are in maintenance: its own entry first (its message is the
    /// more specific one), then the all-tenants entry. The central entry never applies.
    pub fn for_tenant(&self, id: &TenantId) -> Option<&MaintenanceState> {
        self.entries
            .get(&MaintenanceScope::Tenant(id.clone()))
            .or_else(|| self.entries.get(&MaintenanceScope::AllTenants))
    }

    /// The central entry, if the central application is in maintenance.
    pub fn central(&self) -> Option<&MaintenanceState> {
        self.entries.get(&MaintenanceScope::Central)
    }

    /// Every entry: tenants by id, then all tenants, then central.
    pub fn entries(&self) -> impl Iterator<Item = (&MaintenanceScope, &MaintenanceState)> {
        self.entries.iter()
    }

    /// Whether nothing is in maintenance.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Sets or replaces the entry of `scope`.
    pub fn insert(&mut self, scope: MaintenanceScope, state: MaintenanceState) {
        self.entries.insert(scope, state);
    }

    /// Removes the entry of `scope`; `true` when there was one.
    pub fn remove(&mut self, scope: &MaintenanceScope) -> bool {
        self.entries.remove(scope).is_some()
    }
}
