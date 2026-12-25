//! The `TENANCY_PRO_ERROR_LOG*` settings.

use laravel::config::Section;

/// Settings of the central error log, read from the environment when the application starts.
#[derive(Clone, Debug, Section)]
pub struct ErrorLogSettings {
    /// Records failures in the central table `tenancy_error_log`.
    #[env("TENANCY_PRO_ERROR_LOG", default = true)]
    pub enabled: bool,

    /// Entries not seen for this many days are removed (1 to 3650).
    #[env("TENANCY_PRO_ERROR_LOG_DAYS", default = 30)]
    pub days: u64,

    /// Most entries one tenant (or central) keeps, the oldest removed first (1 to 10000).
    #[env("TENANCY_PRO_ERROR_LOG_PER_TENANT", default = 200)]
    pub per_tenant: u64,

    /// Most entries in all (1 to 100000). The tenant with the most entries loses one first.
    #[env("TENANCY_PRO_ERROR_LOG_MAX_ROWS", default = 5000)]
    pub max_rows: u64,
}

impl ErrorLogSettings {
    pub(crate) fn days(&self) -> i64 {
        i64::try_from(self.days.clamp(1, 3_650)).unwrap_or(30)
    }

    pub(crate) fn per_tenant(&self) -> u64 {
        self.per_tenant.clamp(1, 10_000)
    }

    pub(crate) fn max_rows(&self) -> u64 {
        self.max_rows.clamp(1, 100_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_on_and_bounded() {
        let settings = ErrorLogSettings::default();
        assert!(settings.enabled);
        assert_eq!(
            (settings.days(), settings.per_tenant(), settings.max_rows()),
            (30, 200, 5_000)
        );
        let wild = ErrorLogSettings {
            enabled: true,
            days: 0,
            per_tenant: u64::MAX,
            max_rows: 0,
        };
        assert_eq!(
            (wild.days(), wild.per_tenant(), wild.max_rows()),
            (1, 10_000, 1)
        );
    }
}
