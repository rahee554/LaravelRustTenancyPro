//! The kinds of job. To add one: a variant here with its three words and its arm in
//! [`JobKind::run`], and a file beside this one with
//! `pub(super) async fn run(ctx: &ItemContext) -> Result<String, String>`.

mod apply_modules;
mod backup;
mod create;
mod inspect;
mod measure;
mod migrate;
mod migrate_central;
mod purge;
mod restore;
mod seed;
mod setup;

use super::ItemContext;
use crate::admin_console::role::AdminRole;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobKind {
    /// Measure database sizes and keep them.
    Measure,
    /// Look at the database and store the facts.
    Inspect,
    Backup,
    /// Run pending tenant migrations; option `backup=1` takes a backup first.
    Migrate,
    /// Default data; option `module` names one.
    Seed,
    /// Migrate (option `backup=1`), then default data.
    Setup,
    /// Turn on what every tenant has.
    ApplyModules,
    /// Create the tenant the target names (ADMIN-CONSOLE-010).
    Create,
    /// Put a backup in the place of the tenant's data; option `file`.
    Restore,
    /// Back up and drop a tenant whose deletion is due; option `due` for each.
    Purge,
    /// The package's pending migrations of the central database.
    MigrateCentral,
}

impl JobKind {
    /// As stored, at most 24 characters.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Measure => "measure",
            Self::Inspect => "inspect",
            Self::Backup => "backup",
            Self::Migrate => "migrate",
            Self::Seed => "seed",
            Self::Setup => "setup",
            Self::ApplyModules => "modules",
            Self::Create => "create",
            Self::Restore => "restore",
            Self::Purge => "purge",
            Self::MigrateCentral => "migrate-central",
        }
    }

    pub(crate) fn parse(stored: &str) -> Option<Self> {
        [
            Self::Seed,
            Self::Setup,
            Self::ApplyModules,
            Self::Inspect,
            Self::Backup,
            Self::Migrate,
            Self::Create,
            Self::Restore,
            Self::Purge,
            Self::MigrateCentral,
        ]
        .into_iter()
        .chain([Self::Measure])
        .find(|kind| kind.as_str() == stored)
    }

    /// The audit log's word, at most 40 characters.
    pub(crate) const fn action(self) -> &'static str {
        match self {
            Self::Measure => "tenant.sizes",
            Self::Inspect => "tenant.check",
            Self::Backup => "tenant.backup",
            Self::Migrate => "tenant.migrate",
            Self::Seed => "tenant.seed",
            Self::Setup => "tenant.setup",
            Self::ApplyModules => "tenant.modules",
            Self::Create => "tenant.create",
            Self::Restore => "tenant.restore",
            Self::Purge => "tenant.purge",
            Self::MigrateCentral => "central.migrate",
        }
    }

    /// The least role whoever started the job must still have when an item begins: that of the
    /// job's route.
    pub(crate) const fn role(self) -> AdminRole {
        match self {
            Self::Measure
            | Self::Inspect
            | Self::Backup
            | Self::Migrate
            | Self::Seed
            | Self::Setup => AdminRole::Operator,
            Self::ApplyModules
            | Self::Create
            | Self::Restore
            | Self::Purge
            | Self::MigrateCentral => AdminRole::Owner,
        }
    }

    /// The words a page shows.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Measure => "Measure sizes",
            Self::Inspect => "Check",
            Self::Backup => "Back up",
            Self::Migrate => "Migrate",
            Self::Seed => "Seed",
            Self::Setup => "Migrate and seed",
            Self::ApplyModules => "Turn on modules",
            Self::Create => "Create tenant",
            Self::Restore => "Restore",
            Self::Purge => "Delete what is due",
            Self::MigrateCentral => "Migrate the central database",
        }
    }

    /// One item. `Ok` and `Err` are sentences for the operator; neither may hold a secret.
    pub(crate) async fn run(self, ctx: &ItemContext) -> Result<String, String> {
        match self {
            Self::Measure => measure::run(ctx).await,
            Self::Inspect => inspect::run(ctx).await,
            Self::Backup => backup::run(ctx).await,
            Self::Migrate => migrate::run(ctx).await,
            Self::Seed => seed::run(ctx).await,
            Self::Setup => setup::run(ctx).await,
            Self::ApplyModules => apply_modules::run(ctx).await,
            Self::Create => create::run(ctx).await,
            Self::Restore => restore::run(ctx).await,
            Self::Purge => purge::run(ctx).await,
            Self::MigrateCentral => migrate_central::run(ctx).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use laravel::http::Method;

    use super::*;
    use crate::admin_console::routes::{self, Access, PREFIX};

    #[test]
    fn a_job_needs_the_role_of_the_route_that_starts_it() {
        for (kind, path) in [
            (JobKind::Inspect, "/inspect"),
            (JobKind::Backup, "/tenants/acme/backup"),
            (JobKind::Migrate, "/tenants/acme/migrate"),
            (JobKind::Seed, "/modules/seed"),
            (JobKind::Seed, "/tenants/acme/modules/seed"),
            (JobKind::Setup, "/tenants/acme/modules/setup"),
            (JobKind::ApplyModules, "/modules/rules"),
            (JobKind::Create, "/tenants/new"),
            (JobKind::Restore, "/tenants/acme/restore"),
            (JobKind::Purge, "/deletions/purge"),
            (JobKind::MigrateCentral, "/migrations/central"),
            (JobKind::Measure, "/databases/measure"),
            (JobKind::Measure, "/tenants/acme/database/measure"),
        ] {
            let found = routes::find(&Method::POST, &format!("{PREFIX}{path}"));
            let (entry, _) = found.expect(path);
            assert_eq!(JobKind::parse(kind.as_str()), Some(kind));
            assert_eq!(entry.access, Access::Session(kind.role()), "{path}");
        }
    }
}
