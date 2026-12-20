//! Tenant-isolated sessions (ADR-0004 section 5, boot check 3 in section 9; plan/DECISIONS.md
//! decision 4).
//!
//! Two parts:
//!
//! - **Where sessions live.** Only the framework's `database` driver with no fixed connection
//!   and an unqualified table (`SESSION_DRIVER=database`, `SESSION_CONNECTION` unset) can keep
//!   each tenant's sessions in that tenant's own database. The framework's database store looks
//!   the connection up on every read and write, and with no fixed name it takes the default
//!   connection (`laravel-rust-0.3.0/src/session/database.rs:49-57`). That default is the tenant's
//!   only while `TenantConnection` is running, so `StartSession` must run inside it. Route
//!   middleware runs inside the group's (`laravel-rust-http-0.3.0/src/routing/table.rs:858-859`),
//!   so the provider prepends the resolver step and `TenantConnection` to the `web` group, ahead
//!   of `EncryptCookies` and `StartSession` (`TenancyServiceProvider::with_http`,
//!   `provider.rs`). Built without it, the provider makes the `web` group answer 404 before any
//!   session is read. An application that prepends its own middleware to the `web` group later
//!   puts it in front of the tenancy step: it must not touch the session. [`check`] classifies
//!   the session configuration; strict mode refuses everything else, including the framework's default
//!   `cookie` driver (`laravel-rust-core-0.3.0/src/config/session.rs:18-20`, `:107-109`), custom
//!   drivers, a schema-qualified `SESSION_TABLE` (`:39-43`) and `SESSION_DOMAIN` (`:54-57`).
//! - **Which tenant a session belongs to.** The session guard (feature `laravel`) stamps each
//!   session with the tenant it was created under ([`TENANT_KEY`]) and drops a session that
//!   carries another tenant's id, or none ([`guard_action`]).
//!
//! The decisions here are framework-independent; the middleware and the boot adapter are behind
//! the `laravel` feature.

use crate::tenant::TenantId;

#[cfg(feature = "laravel")]
mod boot;
mod check;
#[cfg(feature = "laravel")]
mod guard;

#[cfg(feature = "laravel")]
pub(crate) use boot::boot_problems;
pub use check::{SessionDriver, SessionFindings, SessionSettings, check};
#[cfg(feature = "laravel")]
pub use guard::TenantSessionGuard;
#[cfg(feature = "laravel")]
pub(crate) use guard::register;

/// The session key that holds the id of the tenant the session was created under. Dot notation:
/// the framework stores it as `{"tenancy_pro": {"tenant_id": "<id>"}}`.
pub const TENANT_KEY: &str = "tenancy_pro.tenant_id";

/// What the guard does with the request's session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardAction {
    /// The session was created under the current tenant: keep it.
    Keep,
    /// The session carries another tenant's id, no id, or a value that is not an id: clear it,
    /// give it a new id and CSRF token, and stamp it with the current tenant.
    Reset,
}

/// Decides what happens to a session whose [`TENANT_KEY`] holds `stored`, on a request for
/// `current`. Only an exact match keeps the session. A missing key is never stamped in place,
/// so a session issued before the guard existed cannot be adopted by any tenant (ADR-0004,
/// "Alternatives rejected").
pub fn guard_action(stored: Option<&str>, current: &TenantId) -> GuardAction {
    match stored {
        Some(id) if id == current.as_str() => GuardAction::Keep,
        _ => GuardAction::Reset,
    }
}

#[cfg(all(test, feature = "laravel"))]
mod store_tests;
#[cfg(test)]
mod tests;
