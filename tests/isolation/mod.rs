//! Cross-tenant canary isolation suite (ISO-TEST-001). Each submodule covers one surface: tenant
//! resolution, routing, scope and queues, cache, broadcasting, logging, site, mail, backup and
//! storage. Every test asserts a positive case (the owning tenant gets its data) and a
//! leak-negative case (the other tenant gets nothing). Shared fixtures are in `support.rs`.
//!
//! The suite runs without the framework. Tests that need `resolve_request` or a real disk are
//! behind the `laravel` feature.

mod support;

mod audit;
mod backup;
mod broadcast;
mod cache;
mod logging;
mod mail;
mod resolver;
mod routing;
mod scope_queue;
mod site;
mod storage_paths;

#[cfg(feature = "laravel")]
mod resolve_request;
#[cfg(feature = "laravel")]
mod storage_disk;
