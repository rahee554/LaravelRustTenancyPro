# ADR-0001: Follow the framework's package model

Status: accepted (plan D-009).

Context: laravel-rust 0.3.0 loads packages through a ServiceProvider. Settings are `#[derive(Section)]` types read with `config.discover(env!("CARGO_CRATE_NAME"), env)`. Source: laravel-rust-0.3.0 src/config.rs and laravel-rust-core-0.3.0 src/config.

Decision: expose `TenancyServiceProvider`, read `TenancyConfig` as a Section, and validate it at boot so invalid configuration stops startup.

Consequences: the framework-free core stays separate behind the `laravel` feature. The boot tests in tests/provider_boot.rs cover this.
