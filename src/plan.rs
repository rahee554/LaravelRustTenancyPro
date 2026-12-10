//! "Run only when needed": decides which migrations and seeders are pending for one target.
//!
//! Pure logic. The framework reads the `migrations` table and the seed ledger, and passes the names
//! here. Nothing in this module writes to a database.

use std::collections::BTreeSet;

/// Where a migration or seeder runs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// The central database: tenants, domains, module assignments, seed ledger.
    Central,
    /// One tenant's database, identified by the tenant id.
    Tenant(String),
}

/// The state of one target's migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatus {
    /// Expected migrations that are not recorded yet, in the order they must run.
    pub pending: Vec<String>,
    /// Recorded migrations the code no longer expects, such as those of a disabled module.
    /// They are kept as they are and reported, not treated as an error.
    pub orphaned: Vec<String>,
}

impl MigrationStatus {
    /// Whether `migrate` has work to do for this target.
    pub fn needs_run(&self) -> bool {
        !self.pending.is_empty()
    }
}

/// Compares the migrations the code expects with the ones the database recorded.
///
/// `expected` is in run order. The result keeps that order for `pending`.
pub fn migration_status(expected: &[&str], recorded: &[&str]) -> MigrationStatus {
    let recorded: BTreeSet<&str> = recorded.iter().copied().collect();
    let expected_set: BTreeSet<&str> = expected.iter().copied().collect();

    let pending = expected
        .iter()
        .filter(|name| !recorded.contains(**name))
        .map(|name| (*name).to_owned())
        .collect();
    let orphaned = recorded
        .iter()
        .filter(|name| !expected_set.contains(**name))
        .map(|name| (*name).to_owned())
        .collect();

    MigrationStatus { pending, orphaned }
}

/// Which newly enabled modules still need their seeders run.
///
/// `newly_enabled` comes from `TenantModules::enable`. `seeded` is the ledger of modules whose
/// seeders already ran for this tenant. The result is in the order of `newly_enabled`.
pub fn modules_to_seed(newly_enabled: &[String], seeded: &BTreeSet<String>) -> Vec<String> {
    newly_enabled
        .iter()
        .filter(|module| !seeded.contains(module.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn up_to_date_target_has_nothing_to_run() {
        let status = migration_status(&["a", "b"], &["a", "b"]);
        assert!(status.pending.is_empty());
        assert!(!status.needs_run());
    }

    #[test]
    fn only_missing_migrations_are_pending_in_run_order() {
        let status = migration_status(&["core_1", "inv_1", "sales_1"], &["core_1"]);
        assert_eq!(status.pending, vec!["inv_1", "sales_1"]);
        assert!(status.needs_run());
    }

    #[test]
    fn disabled_module_rows_are_orphaned_not_errors() {
        let status = migration_status(&["core_1"], &["core_1", "serials_1"]);
        assert!(status.pending.is_empty());
        assert_eq!(status.orphaned, vec!["serials_1"]);
    }

    #[test]
    fn fresh_database_runs_everything() {
        let status = migration_status(&["core_1", "inv_1"], &[]);
        assert_eq!(status.pending, vec!["core_1", "inv_1"]);
    }

    #[test]
    fn seeds_only_modules_not_yet_in_the_ledger() {
        let newly = vec!["inventory".to_owned(), "serials".to_owned()];
        let seeded: BTreeSet<String> = ["inventory".to_owned()].into_iter().collect();
        assert_eq!(modules_to_seed(&newly, &seeded), vec!["serials"]);
    }

    #[test]
    fn reenabling_a_seeded_module_does_not_reseed() {
        let newly = vec!["serials".to_owned()];
        let seeded: BTreeSet<String> = ["serials".to_owned()].into_iter().collect();
        assert!(modules_to_seed(&newly, &seeded).is_empty());
    }

    #[test]
    fn central_and_tenant_targets_are_distinct() {
        assert_ne!(Target::Central, Target::Tenant("central".into()));
    }
}
