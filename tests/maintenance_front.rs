//! While a tenant is in maintenance nothing of it answers but `/maintenance`: every other address
//! leads there, whatever the path and method, and no handler, session or tenant database runs.
#![cfg(all(feature = "laravel", feature = "sqlite"))]

#[path = "maintenance_front/application.rs"]
mod application;
#[path = "maintenance_front/kinds.rs"]
mod kinds;
#[path = "maintenance_front/page.rs"]
mod page;
#[path = "maintenance_front/resolvers.rs"]
mod resolvers;
#[path = "maintenance_front/world.rs"]
mod world;
