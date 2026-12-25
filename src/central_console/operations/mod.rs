//! The operations of one tenant, or of all of them, from the page: maintenance, backup, restore,
//! status, migrations and scheduled deletion. Everything here calls the same functions as the
//! commands (`crate::ops`, `crate::backups`); there is no second implementation.
//!
//! Who may be changed is decided here, on the server ([`Act::allowed`]). An application's own
//! tenants are changed only with
//! [`with_tenant_operations`](super::ConsoleOptions::with_tenant_operations), and never restored or
//! scheduled for deletion: the page shows the command. Those two run only for tenants the demo
//! made, and only with the tenant's id typed as confirmation.

mod act;
mod backups;
mod list;
mod squares;
mod stores;

pub(super) use act::start;
pub(super) use list::{show as list, tenant};
pub(super) use squares::{is_square, square};

/// Whether requests of this tenant are answered with the maintenance page right now.
pub(super) async fn in_maintenance(id: &str) -> bool {
    stores::in_maintenance(id).await
}

/// One operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    MaintenanceOn,
    MaintenanceOff,
    Backup,
    Restore,
    Activate,
    Suspend,
    Migrate,
    Schedule,
    Cancel,
}

impl Act {
    const ALL: [Self; 9] = [
        Self::MaintenanceOn,
        Self::MaintenanceOff,
        Self::Backup,
        Self::Restore,
        Self::Activate,
        Self::Suspend,
        Self::Migrate,
        Self::Schedule,
        Self::Cancel,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::MaintenanceOn => "maintenance-on",
            Self::MaintenanceOff => "maintenance-off",
            Self::Backup => "backup",
            Self::Restore => "restore",
            Self::Activate => "activate",
            Self::Suspend => "suspend",
            Self::Migrate => "migrate",
            Self::Schedule => "schedule-deletion",
            Self::Cancel => "cancel-deletion",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|act| act.name() == name)
    }

    /// Replaces or, later, deletes a tenant's data.
    fn is_destructive(self) -> bool {
        matches!(self, Self::Restore | Self::Schedule)
    }

    /// Whether the page may do this. `switched_on` is the application's
    /// `with_tenant_operations`, `demo` whether the demo made this tenant.
    fn allowed(self, switched_on: bool, demo: bool) -> Result<(), &'static str> {
        if self.is_destructive() && !demo {
            return Err(
                "the page restores and deletes only tenants the demo made; use the command",
            );
        }
        if !switched_on && !demo {
            return Err(
                "the application did not allow it: add `.with_tenant_operations()` to the console options, or use the command",
            );
        }
        Ok(())
    }

    /// The command that does the same, for a person to run. Every part is a fixed word or a
    /// tenant id or host, which hold no character a shell reads.
    fn command(self, id: &str, host: &str) -> String {
        match self {
            Self::MaintenanceOn => format!("tenant:maintenance on {id} --confirm={id}"),
            Self::MaintenanceOff => format!("tenant:maintenance off {id}"),
            Self::Backup => format!("tenant:backup {id}"),
            Self::Restore => format!("tenant:restore {id} <backup file> --confirm={id}"),
            Self::Activate => format!("tenant:activate {id}"),
            Self::Suspend => format!("tenant:suspend {id}"),
            Self::Migrate => format!("tenant:migrate --domain={host}"),
            Self::Schedule => format!("tenant:schedule-drop {id} --confirm={id}"),
            Self::Cancel => format!("tenant:schedule-drop {id} --cancel"),
        }
    }
}

/// The text without the folders of any path in it: the page shows file names, never where the
/// server keeps them.
fn without_folders(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            let is_path = word.contains(":\\")
                || word.contains(":/") && !word.contains("://")
                || word
                    .trim_start_matches(['`', '"', '\'', '('])
                    .starts_with('/')
                || word.matches(['/', '\\']).count() > 1;
            if is_path {
                word.rsplit(['/', '\\']).next().unwrap_or(word)
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_and_deleting_are_for_the_demos_own_tenants_only() {
        for act in [Act::Restore, Act::Schedule] {
            for switched_on in [false, true] {
                assert!(act.allowed(switched_on, false).is_err(), "{act:?}");
                assert!(act.allowed(switched_on, true).is_ok(), "{act:?}");
            }
        }
    }

    #[test]
    fn an_applications_tenants_need_the_switch() {
        for act in Act::ALL.into_iter().filter(|act| !act.is_destructive()) {
            assert!(act.allowed(false, false).is_err(), "{act:?}");
            assert!(act.allowed(true, false).is_ok(), "{act:?}");
        }
    }

    #[test]
    fn every_operation_has_one_name_and_a_command() {
        for act in Act::ALL {
            assert_eq!(Act::parse(act.name()), Some(act));
            assert!(act.command("acme", "acme.test").starts_with("tenant:"));
        }
        assert_eq!(Act::parse("drop"), None);
    }

    #[test]
    fn folders_are_left_out_of_messages() {
        let shown =
            without_folders("could not read C:\\app\\storage\\a-1.sqlite or /srv/app/b.sql now");
        assert_eq!(shown, "could not read a-1.sqlite or b.sql now");
        assert_eq!(without_folders("yes and/or no"), "yes and/or no");
    }
}
