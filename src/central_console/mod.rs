//! The test page (feature `central-console`, ADR-0011): it tests every tenant, with load runs,
//! comparisons and tenant operations, and brings demo tenants for an application that has none.
//! It is a page of the Admin Console (ADR-0013) and has no address of its own.
//!
//! The page is off unless every one of these allows it:
//!
//! 1. the cargo feature `central-console` (off by default; it turns `admin-console` on);
//! 2. the application adds [`TenancyConsoleProvider`]: `new(..)` after its own
//!    `TenancyServiceProvider` and `TenancyAdminProvider`, or `demo()` alone;
//! 3. `TENANCY_PRO_CONSOLE=true` and `TENANCY_PRO_ADMIN=true`;
//! 4. `APP_ENV` is exactly `local` or `testing`, and `TENANCY_PRO_STRICT_MODE=false`.
//!
//! [`gate::decide`] turns the environment into [`Decision::Off`] (nothing is there, no error),
//! [`Decision::Mount`], or [`Decision::Refuse`]: a page that was asked for but is not allowed
//! fails boot with the reason, like `TenancyConfig::problems`.
//!
//! Requests reach it only through the console's route table and gate, which name a [`call::Call`]:
//! a session, the owner role, and for everything that starts or changes something the CSRF token,
//! the exact `Origin` and an audit row first. On top of that the page's own rule stays: the caller
//! is on this machine, not forwarded and not sent by another site ([`call::is_local`]). Without
//! all of it the application answers, as for a page nobody has.
//!
//! During a run the server calls probes on the tenants' own hosts. Those are ordinary routes of
//! the `api` and `web` groups at an address that cannot be guessed, and need a pass (`access`).
//!
//! Framework facts (laravel-rust 0.5.0, read from the registry source):
//! - `ServiceProvider::register` runs with the final config, before the application's callbacks
//!   (`laravel-rust-0.5.0/src/foundation/provider.rs:114-121`); `boot` returning `Err` stops the
//!   application from booting (`provider.rs:145-148`).
//! - `Registrar::routing()` adds routes before the application's routing callbacks
//!   (`laravel-rust-0.5.0/src/container/registrar.rs:398-402`).
//! - `Router::prefix`, `RouteGroup::middleware` and `RouteGroup::group`
//!   (`laravel-rust-http-0.5.0/src/routing/router.rs:316-318`, `:470-473`, `:543-553`).
//!
//! No `routing().assets()` and no view namespaces: the asset service answers before the route
//! table on every host, and namespaced views need MiniJinja (ADR-0011 decision 6). The pages
//! and their files are compiled in with `include_str!`.

mod access;
mod assets;
mod budget;
mod call;
mod central;
mod demo;
mod directory;
mod door;
mod fixtures;
pub mod gate;
mod guard;
mod job;
mod mounting;
mod operations;
mod options;
mod probes;
mod provider;
mod state;
mod stats;
mod trace;

pub(crate) use call::{
    Call, Change, PAGE, PAGE_SCRIPTS, Read, TENANT_PAGE, TENANT_PAGE_SCRIPTS, asset, change,
    failed, is_asset, is_local, parameter, read, refused_as_busy,
};
pub use directory::{CentralDirectory, ConsoleDirectory, ConsoleEngine, ConsoleTenant};
pub use fixtures::{ConsoleFixtures, ProbeTables, TABLE_PREFIX};
pub use gate::{Decision, decide};
pub(crate) use mounting::{DemoPage, demo_page, mounted, why_not_shown};
pub use options::{ConsoleConfig, ConsoleOptions, PREFIX};
pub use provider::TenancyConsoleProvider;
pub(crate) use trace::{trace_resolved, trace_scoped, trace_start};

#[cfg(test)]
mod tests;
