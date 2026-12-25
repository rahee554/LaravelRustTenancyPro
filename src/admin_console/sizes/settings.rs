//! How long measurements are kept, and the optional warning limit.

use laravel::config::Section;

/// Settings of the database size measurements.
#[derive(Clone, Debug, Section)]
pub struct SizeSettings {
    /// Days a daily measurement is kept, 1 to 3650. The newest one of a tenant always stays.
    /// Below 31 the change over 30 days cannot be told.
    #[env("TENANCY_PRO_ADMIN_SIZE_KEEP_DAYS", default = 90)]
    pub keep_days: u64,

    /// Tenants above this many MB are marked. 0 marks none. Nothing is ever blocked.
    #[env("TENANCY_PRO_ADMIN_SIZE_WARN_MB", default = 0)]
    pub warn_mb: u64,
}

/// The settings in force.
pub(crate) fn current() -> SizeSettings {
    laravel::config()
        .get::<SizeSettings>()
        .cloned()
        .unwrap_or_default()
}
