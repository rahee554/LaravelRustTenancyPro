//! The central error log: what failed, for which tenant, where and how often.
//!
//! It belongs to the `laravel` feature, not to the Admin Console: requests, queue workers and
//! commands of a process built without the console fail too, and `TenancyServiceProvider` is what
//! knows the tenant. The console only reads the table.
//!
//! Framework hooks (laravel-rust 0.5.0): `Registrar::errors().report_all` receives every failure
//! (status 5xx) of requests, commands and jobs, and the `JobFailed` event names the job. An attempt
//! that will be retried is not a failure to the framework and is not recorded.
//!
//! Recording never touches the request's own work: a failure goes into a bounded queue in memory,
//! and background work writes it. Nothing here calls `laravel::report`, so a failing writer cannot
//! record itself.

mod capture;
mod central;
mod entry;
mod queue;
mod scrub;
pub(crate) mod settings;
pub(crate) mod store;

#[cfg(all(test, feature = "sqlite"))]
pub(crate) mod tests;

pub use settings::ErrorLogSettings;

pub(crate) use capture::{about_tenant, for_tenant};
#[cfg_attr(not(feature = "admin-console"), allow(unused_imports))]
pub(crate) use entry::ErrorKind;
use entry::Event;
use queue::ErrorLog;

use laravel::container::Registrar;
use laravel::context::Context;

/// Adds the reporter and the job listener, unless `TENANCY_PRO_ERROR_LOG` is off.
pub(crate) fn register(app: &mut Registrar) {
    let settings = app
        .config()
        .get::<ErrorLogSettings>()
        .cloned()
        .unwrap_or_default();
    if !settings.enabled {
        return;
    }
    let log = ErrorLog::default();
    app.instance(log.clone());
    app.errors()
        .report_all(move |error| capture::report(&log, error));
    app.events().listen(capture::name_job);
}

/// Records a failure the framework is not told about, such as a failed item of a console job.
/// `place` is a fixed name and `message` is treated as untrusted.
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
pub(crate) async fn record(
    kind: ErrorKind,
    tenant: Option<&str>,
    place: &str,
    error_type: &str,
    message: &str,
) {
    if Context::current().is_none() {
        return;
    }
    if let Ok(log) = laravel::resolve::<ErrorLog>().await {
        let now = entry::now();
        log.push(Event::new(kind, tenant, place, error_type, message, now));
        log.kick();
    }
}

/// How many failures this process could not record since it started.
#[cfg_attr(not(feature = "admin-console"), allow(dead_code))]
pub(crate) async fn dropped() -> u64 {
    match laravel::resolve::<ErrorLog>().await {
        Ok(log) => log.dropped(),
        Err(_) => 0,
    }
}

/// Writes what is queued now.
#[cfg(all(test, feature = "sqlite"))]
pub(crate) async fn flush() {
    if let Ok(log) = laravel::resolve::<ErrorLog>().await {
        log.drain().await;
    }
}
