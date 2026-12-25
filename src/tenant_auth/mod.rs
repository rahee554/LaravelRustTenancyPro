//! Tenant users: who may be signed in where, and ready routes to act as a user (impersonation) and
//! to continue from the central site to a tenant (login handoff). Feature `laravel`. **Off** until
//! you add [`TenancySignInProvider`] and register the routes.
//!
//! **A session is good for one tenant.** [`TenantSessionGuard`](crate::TenantSessionGuard) drops a
//! session made for another tenant, also when both tenants have a user with the same id. If your
//! users are in one central table instead of each tenant's own, add [`TenantMembersOnly`].
//!
//! **The way in.** [`CentralSignIn`] (or [`SignIns::issue`]) asks your [`SignInPolicy`], stores a
//! one-time token for one tenant, one user and one purpose, and sends the browser to the tenant with
//! the token behind a `#`. The tenant's page ([`TenantSignIn`]) posts it. The token is checked by the
//! rules of [`crate::impersonation`], used up by one conditional update, and only then is the user
//! signed in, on a new session. The browser is sent only to a path of the same tenant.
//!
//! **The way out.** An impersonated session ends when the person leaves, signs out or signs in as
//! somebody else, when its time is over, or when the central side calls [`SignIns::end`]. The guard
//! asks the central record on every request, so an ended impersonation stops at the next one. The
//! row in `tenancy_sign_ins` stays: who, as whom, in which tenant, from when, until when.
//!
//! The central table works on MySQL, MariaDB, PostgreSQL and SQLite, and nothing is written to a
//! tenant's database but its own session.

mod central;
mod enter;
mod guard;
mod mark;
mod members;
mod page;
mod path;
mod provider;
mod service;
mod store;

pub use central::{CentralConnection, CentralSignIn, SignInPolicy};
pub use enter::TenantSignIn;
pub use guard::ImpersonationGuard;
pub use mark::{Impersonation, current};
pub use members::{TenantMember, TenantMembersOnly};
pub use provider::{DEFAULT_SESSION, MAX_SESSION, TenancySignInProvider};
pub use service::{GUARD, SignIns};

#[cfg(test)]
mod tests;
