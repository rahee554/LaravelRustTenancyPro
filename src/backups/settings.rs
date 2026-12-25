//! The backup settings that come from the environment.

use std::time::Duration;

use crate::ops::backup::BackupSettings;
use crate::ops::tenant_backup::scoped::FileLimits;

/// `TENANCY_PRO_BACKUP_DIR`, when it is set.
pub(super) fn backup_dir() -> Option<String> {
    std::env::var("TENANCY_PRO_BACKUP_DIR")
        .ok()
        .filter(|dir| !dir.trim().is_empty())
}

/// The MySQL tools and the time limit. `routines` is left off.
pub(super) fn tools() -> laravel::Result<BackupSettings> {
    // The directory is decided by the `BackupLocation`.
    let mut settings = BackupSettings::new("");
    if let Ok(program) = std::env::var("TENANCY_PRO_MYSQLDUMP") {
        settings.dump_program = program;
    }
    if let Ok(program) = std::env::var("TENANCY_PRO_MYSQL") {
        settings.client_program = program;
    }
    if let Some(limit) = backup_timeout(std::env::var("TENANCY_PRO_BACKUP_TIMEOUT").ok())? {
        settings.timeout = limit;
    }
    Ok(settings)
}

/// `TENANCY_PRO_BACKUP_TIMEOUT`: the whole seconds one run of a tool, or one
/// copy of a SQLite database, may take.
/// `None`: unset or empty, so the default stays. Zero and anything else is refused.
fn backup_timeout(value: Option<String>) -> laravel::Result<Option<Duration>> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(text) => match text.parse::<u64>() {
            Ok(seconds) if seconds > 0 => Ok(Some(Duration::from_secs(seconds))),
            _ => Err(laravel::Error::msg(
                "TENANCY_PRO_BACKUP_TIMEOUT must be a whole number of seconds, at least 1",
            )),
        },
    }
}

/// `TENANCY_PRO_BACKUP_FILES_MAX_GB`: the most GiB of files that one backup holds, and that a restore
/// unpacks. Unset or empty: 100. Zero and anything else is refused.
fn most_files(value: Option<String>) -> laravel::Result<FileLimits> {
    match value.as_deref().map(str::trim) {
        None | Some("") => Ok(FileLimits::default()),
        Some(text) => match text.parse::<u64>() {
            Ok(gib) if gib > 0 => Ok(FileLimits::of_gib(gib)),
            _ => Err(laravel::Error::msg(
                "TENANCY_PRO_BACKUP_FILES_MAX_GB must be a whole number of GiB, at least 1",
            )),
        },
    }
}

/// [`most_files`] of the environment.
pub(super) fn file_limits() -> laravel::Result<FileLimits> {
    most_files(std::env::var("TENANCY_PRO_BACKUP_FILES_MAX_GB").ok())
}

/// `TENANCY_PRO_BACKUP_ROUTINES`: `true` or `1` makes `tenant:backup` dump routines, triggers and
/// events; unset, empty, `false` or `0` leaves them out. Any other value is refused.
fn backup_routines(value: Option<String>) -> laravel::Result<bool> {
    match value.as_deref().map(str::trim) {
        None | Some("" | "0" | "false") => Ok(false),
        Some("1" | "true") => Ok(true),
        Some(_) => Err(laravel::Error::msg(
            "TENANCY_PRO_BACKUP_ROUTINES must be true or false",
        )),
    }
}

/// [`backup_routines`] of the environment.
pub(crate) fn routines() -> laravel::Result<bool> {
    backup_routines(std::env::var("TENANCY_PRO_BACKUP_ROUTINES").ok())
}

/// Puts `TENANCY_PRO_PG_DUMP` and `TENANCY_PRO_PG_RESTORE` in the place of the engine's tool paths.
#[cfg(feature = "postgres")]
pub(super) fn postgres_tools(pg: &mut crate::postgres::PgBackup) {
    if let Ok(program) = std::env::var("TENANCY_PRO_PG_DUMP") {
        pg.dump_program = program;
    }
    if let Ok(program) = std::env::var("TENANCY_PRO_PG_RESTORE") {
        pg.restore_program = program;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeout_is_a_positive_number_of_seconds() {
        let read = |text: &str| backup_timeout(Some(text.to_owned()));
        assert_eq!(backup_timeout(None).unwrap(), None);
        assert_eq!(read(" ").unwrap(), None);
        assert_eq!(read(" 7200 ").unwrap(), Some(Duration::from_secs(7200)));
        for bad in ["0", "-1", "1.5", "2h", "none"] {
            let err = read(bad).unwrap_err().to_string();
            assert!(err.contains("TENANCY_PRO_BACKUP_TIMEOUT"), "{bad}: {err}");
        }
    }

    #[test]
    fn the_most_files_is_a_positive_number_of_gib() {
        let read = |text: &str| most_files(Some(text.to_owned()));
        assert_eq!(most_files(None).unwrap(), FileLimits::default());
        assert_eq!(read(" ").unwrap(), FileLimits::default());
        assert_eq!(read(" 2 ").unwrap().bytes, 2 << 30);
        for bad in ["0", "-1", "1.5", "2G", "none"] {
            let err = read(bad).unwrap_err().to_string();
            assert!(
                err.contains("TENANCY_PRO_BACKUP_FILES_MAX_GB"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn routines_are_off_unless_the_setting_says_true() {
        for off in [None, Some(""), Some("0"), Some("false"), Some(" false ")] {
            assert!(!backup_routines(off.map(str::to_owned)).unwrap(), "{off:?}");
        }
        for on in ["1", "true", " true"] {
            assert!(backup_routines(Some(on.to_owned())).unwrap(), "{on:?}");
        }
        for bad in ["yes", "TRUE", "on", "2"] {
            assert!(backup_routines(Some(bad.to_owned())).is_err(), "{bad:?}");
        }
    }
}
