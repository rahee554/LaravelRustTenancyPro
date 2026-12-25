//! What a backup holds: the tenant's database, its files, or both.

use std::fmt;

/// The end of the name of an archive of a tenant's files.
pub(crate) const FILES_EXTENSION: &str = "files.tar";
/// The end of the name of the small file that joins a database backup and a file archive.
pub(crate) const SET_EXTENSION: &str = "both";

/// What a backup holds. The end of a backup's file name says the same ([`BackupScope::of_file`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BackupScope {
    /// The tenant's database only: what `tenant:backup` writes when nothing is said.
    #[default]
    Database,
    /// The tenant's `files/` folder only.
    Files,
    /// The database and the files.
    Both,
}

impl BackupScope {
    /// Every scope, in the order a list of choices shows them.
    pub const ALL: [Self; 3] = [Self::Database, Self::Files, Self::Both];

    /// The word used in `--scope` and in a manifest.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Files => "files",
            Self::Both => "both",
        }
    }

    /// The words for a person.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Database => "Database",
            Self::Files => "Files",
            Self::Both => "Database and files",
        }
    }

    /// Reads [`name`](Self::name); `storage` is another word for `files`. `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "database" => Some(Self::Database),
            "files" | "storage" => Some(Self::Files),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    /// Whether the database is in it.
    pub const fn has_database(self) -> bool {
        matches!(self, Self::Database | Self::Both)
    }

    /// Whether the files are in it.
    pub const fn has_files(self) -> bool {
        matches!(self, Self::Files | Self::Both)
    }

    /// What the backup file of this name holds, by the end of its name. A name that is no backup at
    /// all counts as a database backup, which is then refused by its extension.
    pub fn of_file(name: &str) -> Self {
        let ends = |extension: &str| {
            name.strip_suffix(extension)
                .is_some_and(|rest| rest.ends_with('.'))
        };
        if ends(FILES_EXTENSION) {
            Self::Files
        } else if ends(SET_EXTENSION) {
            Self::Both
        } else {
            Self::Database
        }
    }
}

impl fmt::Display for BackupScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::BackupScope::{self, Both, Database, Files};

    #[test]
    fn a_scope_reads_back_from_its_name_and_from_a_file_name() {
        for scope in BackupScope::ALL {
            assert_eq!(BackupScope::parse(scope.name()), Some(scope));
            assert_eq!(scope.has_database(), scope != Files);
            assert_eq!(scope.has_files(), scope != Database);
        }
        assert_eq!(BackupScope::parse("storage"), Some(Files));
        for other in ["", "Database", "all", "both ", "none"] {
            assert_eq!(BackupScope::parse(other), None, "{other}");
        }
        for (name, scope) in [
            ("a-1.sql", Database),
            ("a-1.sqlite", Database),
            ("a-1.dump", Database),
            ("a-1.files.tar", Files),
            ("a-1.both", Both),
            ("a-1both", Database),
            ("a-1.tar", Database),
        ] {
            assert_eq!(BackupScope::of_file(name), scope, "{name}");
        }
    }

    #[test]
    fn nothing_said_is_the_database_only() {
        assert_eq!(BackupScope::default(), Database);
    }
}
