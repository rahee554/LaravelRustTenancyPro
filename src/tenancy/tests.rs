//! The helpers of `tenancy`, offline. `state` runs every combination of marker and connection,
//! `schedules` every order in which two tenants can be polled, `within` and `spawned` use SQLite
//! tenants, and `http` goes through the connection middleware of every engine.

use laravel::context::get_hidden;
use laravel::db;

use super::*;
use crate::queue::TENANT_MARKER;
use crate::tenant::TenantId;

mod http;
mod state;

#[cfg(feature = "sqlite")]
mod schedules;
#[cfg(feature = "sqlite")]
mod spawned;
#[cfg(feature = "sqlite")]
mod within;

fn id(text: &str) -> TenantId {
    TenantId::new(text).expect("valid id")
}

/// A marker and a default connection.
type Place = (Option<String>, String);

/// Where the running code is.
fn seen() -> Place {
    (
        get_hidden::<String>(TENANT_MARKER),
        db::manager().default_connection_name(),
    )
}

/// What [`seen`] gives in `tenant`.
#[cfg(feature = "sqlite")]
fn in_tenant(tenant: &str) -> Place {
    (Some(tenant.to_owned()), format!("tenant:{tenant}"))
}

/// What [`seen`] gives in the central code of a test application.
#[cfg(feature = "sqlite")]
fn central() -> Place {
    (None, "central".to_owned())
}
