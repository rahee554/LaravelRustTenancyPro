//! What a backup, a restore or a put-back with a scope did, and its console lines.

use std::path::PathBuf;

use crate::ops::backup::BackupReport;
use crate::ops::backup::scope::BackupScope;
use crate::ops::restore::{LIVE_WARNING, RestoreReport};
use crate::ops::tenant_backup::{PutBackReport, restore_lines};

/// How many files, and the sum of their lengths.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileCount {
    /// Regular files. Folders are not counted.
    pub files: u64,
    /// The sum of their lengths.
    pub bytes: u64,
}

impl std::fmt::Display for FileCount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = if self.files == 1 { "" } else { "s" };
        write!(f, "{} file{s}, {} bytes", self.files, self.bytes)
    }
}

/// What a backup wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedBackupReport {
    /// The tenant.
    pub tenant: String,
    /// The name of its database, whether or not the backup holds it.
    pub database: String,
    /// What was asked for, and is in the backup.
    pub scope: BackupScope,
    /// The file to name in a restore.
    pub file: PathBuf,
    /// The database backup, when the scope has one. With [`BackupScope::Database`] it is `file`.
    pub database_file: Option<PathBuf>,
    /// The archive of the files, when the scope has one. With [`BackupScope::Files`] it is `file`.
    pub files_file: Option<PathBuf>,
    /// What the archive holds.
    pub files: Option<FileCount>,
    /// Problems that did not stop the backup.
    pub warnings: Vec<String>,
}

impl ScopedBackupReport {
    pub(super) fn of_database(report: BackupReport) -> Self {
        Self {
            tenant: report.tenant,
            database: report.database,
            scope: BackupScope::Database,
            database_file: Some(report.file.clone()),
            file: report.file,
            files_file: None,
            files: None,
            warnings: report.warning.into_iter().collect(),
        }
    }

    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let (tenant, database, file) = (&self.tenant, &self.database, self.file.display());
        let count = self.files.unwrap_or_default();
        let mut out = match self.scope {
            BackupScope::Database => {
                vec![
                    format!("Backed up tenant {tenant} (database {database}) to {file}"),
                    "The tenant's files are not in this backup.".to_owned(),
                ]
            }
            BackupScope::Files => vec![
                format!("Backed up the files of tenant {tenant} ({count}) to {file}"),
                "The database is not in this backup.".to_owned(),
            ],
            BackupScope::Both => vec![
                format!("Backed up tenant {tenant} (database {database}, and {count}) to {file}"),
                "It belongs to the two backups of the same name beside it; keep them together."
                    .to_owned(),
            ],
        };
        if self.scope.has_files() {
            out.push(format!("Note: {}.", super::ONLY_LOCAL));
        }
        out.extend(self.warnings.iter().map(|w| format!("Warning: {w}")));
        out
    }
}

/// What a restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedRestoreReport {
    /// The tenant.
    pub tenant: String,
    /// What the backup held, and was replaced.
    pub scope: BackupScope,
    /// The backup file that was named.
    pub file: PathBuf,
    /// The restore of the database, when the backup held one.
    pub database: Option<RestoreReport>,
    /// The files that were put in place, when the backup held them.
    pub files: Option<FileCount>,
    /// The backup of the earlier data, with the same scope; `None` with `--no-backup`.
    pub pre_restore_backup: Option<PathBuf>,
    /// Whether an active tenant was restored (`--live`).
    pub live: bool,
    /// Problems that did not stop the restore.
    pub warnings: Vec<String>,
}

impl ScopedRestoreReport {
    /// What the backup did not hold, and so was not changed. Empty when it held both.
    pub fn unchanged(&self) -> &'static str {
        match self.scope {
            BackupScope::Database => "The tenant's files were not changed.",
            BackupScope::Files => "The tenant's database was not changed.",
            BackupScope::Both => "",
        }
    }

    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = match (&self.database, self.files) {
            (Some(report), None) => restore_lines(report),
            (Some(report), Some(count)) => {
                let mut lines = restore_lines(&RestoreReport {
                    pre_restore_backup: self.pre_restore_backup.clone(),
                    ..report.clone()
                });
                lines.insert(1, format!("Restored its files ({count})"));
                lines
            }
            (None, files) => {
                let count = files.unwrap_or_default();
                let mut lines = vec![format!(
                    "Restored the files of tenant {} ({count}) from {}",
                    self.tenant,
                    self.file.display()
                )];
                lines.push(match &self.pre_restore_backup {
                    Some(path) => format!("Pre-restore backup: {}", path.display()),
                    None => "Warning: --no-backup: no pre-restore backup was taken.".to_owned(),
                });
                if self.live {
                    lines.push(LIVE_WARNING.to_owned());
                }
                lines
            }
        };
        if !self.unchanged().is_empty() {
            out.push(self.unchanged().to_owned());
        }
        out.extend(self.warnings.iter().map(|w| format!("Warning: {w}")));
        out
    }
}

/// What a put-back did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedPutBackReport {
    /// The tenant.
    pub tenant: String,
    /// The database, when a restore of it was cut off (PostgreSQL).
    pub database: Option<PutBackReport>,
    /// The backup of the files that were in place, when a restore of the files was cut off.
    pub replaced_files: Option<PathBuf>,
    /// Whether the tenant was active (`--live`).
    pub live: bool,
}

impl ScopedPutBackReport {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(file) = &self.replaced_files {
            out.push(format!(
                "Put the earlier files of tenant {} back",
                self.tenant
            ));
            out.push(format!("Backup of what they replaced: {}", file.display()));
        }
        match &self.database {
            Some(report) => out.extend(report.lines()),
            None => {
                out.push(
                    "The database was not changed. If the restore was of both, look at it, and \
                     restore the backup that was made first if it is not right."
                        .to_owned(),
                );
                if self.live {
                    out.push(LIVE_WARNING.to_owned());
                }
            }
        }
        out
    }
}
