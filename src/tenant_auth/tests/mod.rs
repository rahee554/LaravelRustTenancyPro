//! `tenant_auth`: the decisions over their whole input space, the central table, and the routes
//! over HTTP. The database tests use a SQLite central database in a temporary folder.

mod decisions;
#[cfg(feature = "sqlite")]
mod http;
#[cfg(feature = "sqlite")]
mod http_central;
mod live;
#[cfg(feature = "sqlite")]
mod store;
#[cfg(feature = "sqlite")]
mod support;

use super::service::GUARD;
use crate::impersonation::{Purpose, StoredToken};

const VERIFIER: &str = "VVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVV";

/// A token for user 1 of `tenant`, bound to that tenant's database, working until second 1000.
fn token(selector: &str, tenant: &str, purpose: Purpose) -> StoredToken {
    StoredToken {
        selector: selector.to_owned(),
        verifier_hash: "hash".to_owned(),
        tenant_id: tenant.to_owned(),
        tenant_identity: Some(format!("tenant_{tenant}")),
        user_id: "1".to_owned(),
        guard: GUARD.to_owned(),
        redirect_path: "/dashboard".to_owned(),
        started_by: "support:7".to_owned(),
        purpose: purpose.as_str().to_owned(),
        expires_at: 1_000,
        consumed_at: None,
    }
}
