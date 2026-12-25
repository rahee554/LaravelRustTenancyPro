//! The opt-in Admin Console (ADR-0013): signed-in operators only, off by default.
//!
//! When `TENANCY_PRO_ADMIN=true`, one global middleware answers below the console's prefix (`routes::PREFIX`). It adds
//! no route: a request it does not admit goes on unchanged, so its answer is the answer of an
//! application without the console.
//!
//! With the feature `central-console` the test page (ADR-0011) is one of its pages, behind the same
//! table and gate (`test_page`). The test page's own code never decides who may ask.

mod access;
mod actions;
pub(crate) mod audit_log;
mod audited;
mod auth;
mod checker;
mod commands;
mod danger;
mod directory;
mod format;
mod forms;
mod front;
mod gate;
mod homepage;
mod html;
mod inspector;
mod jobs;
mod layout;
mod module_view;
mod nav;
mod net;
mod new_tenant;
mod notices;
mod pages;
mod params;
mod provider;
mod registry;
mod respond;
mod role;
mod routes;
// Some parts of these are first used by later slices.
#[allow(dead_code)]
mod secrets;
mod settings;
mod sizes;
mod start;
#[allow(dead_code)]
mod store;
mod tenant_domains;
mod tenant_port;
#[cfg(feature = "central-console")]
mod test_page;
mod text;
mod token;

pub use auth::link::sign_in_link;
pub use directory::AdminDirectory;
pub use provider::TenancyAdminProvider;
pub use role::AdminRole;
pub use settings::AdminSettings;
pub(crate) use sizes::store_now;
pub use token::AdminToken;

#[cfg(feature = "central-console")]
pub(crate) use provider::{OwnAdmin, admin_migrations};
#[cfg(feature = "central-console")]
pub(crate) use routes::PREFIX;
#[cfg(feature = "central-console")]
pub(crate) use secrets::{keyed, token_matches};
#[cfg(all(test, feature = "central-console"))]
pub(crate) use test_page::addresses as test_page_addresses;
#[cfg(feature = "central-console")]
pub(crate) use test_page::register_demo_link;

/// In the configuration when the console's tables are not on the application's default connection:
/// the demo of the test page keeps them in its own registry.
#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "central-console"), allow(dead_code))]
pub(crate) struct CentralConnection(pub(crate) String);

/// The name of the central connection.
fn central_name() -> String {
    let config = laravel::config();
    match config.get::<CentralConnection>() {
        Some(named) => named.0.clone(),
        None => config.database.default.clone(),
    }
}

/// The central connection, always by name (console code never relies on a tenant's default).
fn central() -> laravel::Result<laravel::db::Connection> {
    laravel::db::connection(&central_name())
}

/// The server's clock in Unix seconds.
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
