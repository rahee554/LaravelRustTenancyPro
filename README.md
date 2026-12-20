<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo-dark-transparent.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/logo-light-transparent.svg">
    <img alt="tenancy-pro for Laravel Rust" src="assets/brand/logo-light-transparent.svg" width="560">
  </picture>
</p>

<p align="center">
  <strong>Database-per-tenant multitenancy for Laravel Rust.</strong><br>
  One application. Many businesses. No shared data.
</p>

<p align="center">
  <a href="docs/site/index.html">Documentation</a> ·
  <a href="docs/INSTALLATION.md">Install</a> ·
  <a href="docs/GUIDE.md">Usage guide</a> ·
  <a href="docs/AI-GUIDE.md">AI guide</a> ·
  <a href="docs/ROADMAP.md">Roadmap</a> ·
  <a href="CONTRIBUTING.md">Contribute</a> ·
  <a href="docs/index.html">Project page</a>
</p>

<p align="center">
  <img alt="status: in development" src="https://img.shields.io/badge/status-in%20development-orange">
  <img alt="Rust 1.99+" src="https://img.shields.io/badge/rust-1.99%2B-blue">
  <img alt="laravel-rust 0.3.0" src="https://img.shields.io/badge/laravel--rust-0.3.0-red">
  <img alt="license MIT" src="https://img.shields.io/badge/license-MIT-green">
</p>

---

Each customer (**tenant**) of your Laravel Rust application gets its **own database**, its **own ERP module set**, and its **own isolated resources**. A request that cannot be matched to a tenant is refused with a 404. It never falls back to the central database.

It is the Rust successor to the PHP package `artflow-studio/tenancy`, with that package's weak spots fixed: credentials are never shown, the central database is never used silently, and tenant configuration is validated at boot.

> **Status: in development.** The framework integration, configuration, module catalog, migrations, pools, tenant identity, secrets, the request path and the isolation design (ADR-0004) are built and tested in unit and in-process tests. The live MySQL integration tests still need a running Docker daemon. See the [roadmap](docs/ROADMAP.md) for exactly what is done.

---

## Why it exists

| Problem in a shared database | What laravel-rust-tenancy-pro does |
|---|---|
| One bug or one bad query can expose every customer's data | Each tenant has its own database and its own connection scope |
| Every customer gets every module, even ones they did not buy | A tenant runs only the migrations and routes of the modules it has enabled |
| An unknown host quietly uses the default database | A request with no tenant is refused. Central fallback is off, and strict mode refuses it |
| Credentials leak into logs and debug output | Passwords are a `Secret`, always shown as `[redacted]` |
| A bad setting is found in production | Invalid `TENANCY_PRO_*` values stop the application at boot |

## How it fits together

```
 request ──► tenant resolver ──► tenant registry (cached) ──► status check
                                                                  │
                    ┌─────────────────────────────────────────────┘
                    ▼
        pool budget (bounded) ──► db::using_connection(tenant) ──► your handler
                                                                  │
                                       central database is never used here
```

- **Resolver:** finds the tenant from the domain, a path segment or a header (`ResolverKind`).
- **Registry:** a bounded, time-limited cache of tenants, with explicit invalidation.
- **Pools:** per-tenant connection pools under a global budget, with idle and LRU eviction. Leased pools are never evicted.
- **Context:** the request runs inside the framework's scoped default connection, so the tenant's queries go to the tenant's database.

Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full picture.

## Quick start

Add the crate (it is not on crates.io yet, so use the path):

```toml
[dependencies]
laravel-rust-tenancy-pro = { path = "../laravel-rust-tenancy-pro", features = ["mysql"] }
```

Register the provider. This validates configuration at boot and adds tenancy to your application:

```rust
use laravel_rust_tenancy_pro::TenancyServiceProvider;

Application::configure()
    .with_providers(|providers| {
        providers.add(TenancyServiceProvider::new());
    })
    .run()
```

With only `TenancyServiceProvider::new()`, every tenant route answers 404 by design. To serve tenant requests, add a resolver and a connection, as described in the [usage guide](docs/GUIDE.md#first-steps).

The full install steps, including the environment file, are in [docs/INSTALLATION.md](docs/INSTALLATION.md).

## Documentation

| Read | For |
|---|---|
| [Installation](docs/INSTALLATION.md) | adding the crate, the environment file, the first run |
| [Usage guide](docs/GUIDE.md) | everyday tasks, configuration, troubleshooting |
| [AI guide](docs/AI-GUIDE.md) | install and use the crate with an AI coding assistant |
| [Roadmap](docs/ROADMAP.md) | what is done, what is in progress, what is planned |
| [Contributing](CONTRIBUTING.md) | how to build, test and send a change |
| [Security](SECURITY.md) | how to report a vulnerability |
| [Changelog](CHANGELOG.md) | what changed in each version |
| [Architecture](docs/ARCHITECTURE.md) · [Logic](docs/LOGIC.md) · [Structure](docs/STRUCTURE.md) | how it is built |
| [Tenant isolation](docs/ISOLATION.md) | what is isolated per tenant, and the rules for tenant code |
| [Decisions](docs/DECISIONS/README.md) | architecture decision records |
| [Feature parity](docs/FEATURE_PARITY.md) · [Command parity](docs/COMMANDS_PARITY.md) | what the PHP package does and what has a Rust counterpart |
| [PHP analysis](docs/PHP_ANALYSIS.md) | the PHP package this crate ports, and its weak points |

## Development

Verification commands, run from the crate root:

```
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
```

The MySQL integration tests are `#[ignore]`d and need a running server. Start Docker Desktop, then run `cargo test --features mysql -- --ignored`.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a change. Tenant isolation is the non-negotiable rule: a change that can route tenant data to the wrong database will not be merged.

## License

MIT, as declared in [Cargo.toml](Cargo.toml).
