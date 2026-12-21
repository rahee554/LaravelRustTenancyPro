//! The package-owned central test console (feature `central-console`, ADR-0011). Phase 1: the
//! mount gate, the request guard, the provider and one page.
//!
//! The console is off unless four independent switches all allow it:
//!
//! 1. the cargo feature `central-console` (off by default);
//! 2. the application adds [`TenancyConsoleProvider`] after `TenancyServiceProvider`;
//! 3. `TENANCY_PRO_CONSOLE=true`;
//! 4. `APP_ENV` is exactly `local` or `testing`, and `TENANCY_PRO_STRICT_MODE=false`.
//!
//! [`gate::decide`] turns the last two into [`Decision::Off`] (nothing is mounted, no error),
//! [`Decision::Mount`], or [`Decision::Refuse`]: a console that was asked for but is not allowed
//! fails boot with the reason, like `TenancyConfig::problems`.
//!
//! When mounted, every route under [`PREFIX`] runs behind a [`ConsoleGuard`]. A refused request
//! gets the crate's canonical 404 ([`crate::middleware::not_found`]), never 403, so it does not
//! reveal that the console exists.
//!
//! Framework facts (laravel-rust 0.4.0, read from the registry source):
//! - `ServiceProvider::register` runs with the final config, before the application's callbacks
//!   (`laravel-rust-0.4.0/src/foundation/provider.rs:114-121`); `boot` returning `Err` stops the
//!   application from booting (`provider.rs:145-148`).
//! - `Registrar::routing()` adds routes before the application's routing callbacks
//!   (`laravel-rust-0.4.0/src/container/registrar.rs:386-390`), and `Routing::routes` registers
//!   routes without a middleware group, so the tenant front of `web` and `api` does not run
//!   (`laravel-rust-http-0.4.0/src/routing/files.rs:38-42`).
//! - `Router::prefix`, `RouteGroup::middleware` and `RouteGroup::group`
//!   (`laravel-rust-http-0.4.0/src/routing/router.rs:316-318`, `:470-473`, `:543-553`).
//! - `TrustHosts` checks nothing in `local` and `testing`
//!   (`laravel-rust-http-0.4.0/src/http/middleware/hosts.rs:109-112`), so the guard's own host
//!   check is the DNS-rebinding defence.
//!
//! No `routing().assets()` and no view namespaces: the asset service answers before the route
//! table on every host, and namespaced views need MiniJinja (ADR-0011 decision 6). The page is
//! compiled in with `include_str!` and served by a guarded handler.

pub mod gate;
mod guard;
mod options;
mod provider;

pub use gate::{Decision, decide};
pub use guard::{CONSOLE_HEADER, ConsoleGuard, GuardKind, RequestFacts};
pub use options::{ConsoleConfig, ConsoleOptions, DEFAULT_HOST, PREFIX};
pub use provider::TenancyConsoleProvider;

#[cfg(test)]
mod tests;
