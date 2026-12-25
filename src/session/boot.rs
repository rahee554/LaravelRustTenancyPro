//! The boot adapter: reads the framework's `session` config section for [`super::check`].

use laravel::config::session::{Driver, Session as SessionConfig};

use super::{SessionDriver, SessionFindings, SessionSettings, check};
use crate::config::TenancyConfig;

/// The isolation-relevant part of the framework's session section: `driver`, `connection`,
/// `table` and `domain` (`laravel-rust-core-0.5.0/src/config/session.rs:19-20`, `:37-38`,
/// `:42-43`, `:56-57`). The framework's env reader treats a blank value, `null` or `empty` as
/// unset (`laravel-rust-core-0.5.0/src/config/env.rs:334-339`), so `Some` is a real value.
fn settings_from(session: &SessionConfig) -> SessionSettings {
    let driver = match &session.driver {
        Driver::Database => SessionDriver::Database,
        Driver::Cookie => SessionDriver::Cookie,
        Driver::File => SessionDriver::File,
        Driver::Redis => SessionDriver::Redis,
        Driver::Memory => SessionDriver::Memory,
        Driver::Custom(name) => SessionDriver::Custom(name.clone()),
    };
    SessionSettings {
        driver,
        connection: session.connection.clone(),
        table: session.table.clone(),
        domain: session.domain.clone(),
    }
}

/// Everything the session check finds for the application's configuration: errors (strict mode
/// only) and warnings.
pub(crate) fn boot_findings(tenancy: &TenancyConfig, session: &SessionConfig) -> SessionFindings {
    check(&settings_from(session), tenancy.strict_mode)
}

/// Passes each session warning to `report` and returns the problems that stop the application
/// from booting: in strict mode, every setting [`check`] refuses. Empty when strict mode is off,
/// so a non-strict deployment boots but its warnings still reach `report`.
pub(crate) fn boot_problems(
    tenancy: &TenancyConfig,
    session: &SessionConfig,
    mut report: impl FnMut(String),
) -> Vec<String> {
    let findings = boot_findings(tenancy, session);
    for warning in findings.warnings {
        report(warning);
    }
    findings.errors
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `Section` derive generates `Default` from the `#[env(..., default = ...)]` values, so
    /// the default session section uses the framework's default `cookie` driver.
    fn tenancy(strict_mode: bool) -> TenancyConfig {
        TenancyConfig {
            strict_mode,
            ..TenancyConfig::default()
        }
    }

    #[test]
    fn a_non_strict_cookie_config_boots_and_reports_a_warning() {
        let session = SessionConfig::default();
        assert_eq!(session.driver, Driver::Cookie);
        let mut reported = Vec::new();
        let problems = boot_problems(&tenancy(false), &session, |w| reported.push(w));
        assert!(problems.is_empty());
        assert_eq!(reported.len(), 1);
        assert!(reported[0].contains("SESSION_DRIVER=cookie"));
    }

    #[test]
    fn a_strict_cookie_config_stops_the_boot_and_reports_nothing() {
        let mut reported = Vec::new();
        let problems = boot_problems(&tenancy(true), &SessionConfig::default(), |w| {
            reported.push(w)
        });
        assert_eq!(problems.len(), 1);
        assert!(reported.is_empty());
    }

    #[test]
    fn the_session_table_reaches_the_check() {
        let session = SessionConfig {
            driver: Driver::Database,
            table: "central.sessions".to_owned(),
            ..SessionConfig::default()
        };
        let findings = boot_findings(&tenancy(true), &session);
        assert_eq!(findings.errors.len(), 1);
        assert!(findings.errors[0].contains("SESSION_TABLE"));
        assert!(!findings.errors[0].contains("central"));
    }
}
