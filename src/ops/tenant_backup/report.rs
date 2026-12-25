//! What a put-back did, and the console lines of a restore on any engine.

use std::path::PathBuf;

use crate::ops::restore::{LIVE_WARNING, RestoreReport};

/// What [`TenantBackups::put_back`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutBackReport {
    /// The tenant.
    pub tenant: String,
    /// Its database name.
    pub database: String,
    /// The backup of what was in place before; `None` when there was nothing.
    pub replaced: Option<PathBuf>,
    /// Whether the tenant was active (`--live`).
    pub live: bool,
}

impl PutBackReport {
    /// Output lines for the console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = vec![format!(
            "Put the earlier data of tenant {} (database {}) back",
            self.tenant, self.database
        )];
        let replaced = self.replaced.iter();
        out.extend(replaced.map(|file| format!("Backup of what it replaced: {}", file.display())));
        if self.live {
            out.push(LIVE_WARNING.to_owned());
        }
        out
    }
}

/// The console lines of a restore on any engine. [`RestoreReport::lines`] words its warnings for a
/// MySQL dump, which is the only backup named `.sql`.
pub fn restore_lines(report: &RestoreReport) -> Vec<String> {
    if report.file.extension().is_some_and(|ext| ext == "sql") {
        return report.lines();
    }
    let plain = RestoreReport {
        forced: false,
        routines: false,
        ..report.clone()
    };
    let mut out = plain.lines();
    if report.forced {
        out.push(
            "Warning: --force skipped the check that the backup is of this tenant; the engine and, \
             with a manifest, the checksum were still checked."
                .to_owned(),
        );
    }
    if report.routines {
        out.push(
            "Warning: --allow-routines accepted stored functions and triggers in the backup."
                .to_owned(),
        );
    }
    out
}
