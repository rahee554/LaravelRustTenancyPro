# AI guide: install and use laravel-rust-tenancy-pro

This page is for AI coding assistants (Claude Code, Codex, Cursor, Copilot and others) working in an application that uses laravel-rust-tenancy-pro, or in this crate itself. It is written to be followed step by step. Human readers should use [INSTALLATION.md](INSTALLATION.md) and [GUIDE.md](GUIDE.md).

## Rules to follow first

1. **Verify every framework API against the source.** Framework is `laravel-rust` 0.3.0. Find it in the cargo registry (`~/.cargo/registry/src/index.crates.io-*/laravel-rust-*-0.3.0`) and cite `file:line`. Never guess a method name.
2. **Never route tenant work to the central database.** A request, job or command with no tenant must be refused, not run centrally.
3. **Never print credentials.** Tenant passwords are `Secret`. Do not log, `Debug`-print or serialize them.
4. **Do not claim a result you did not see.** Run the commands below and quote the real output. Mark anything that did not run as not verified.
5. **Do not push, publish or merge** without the owner's explicit authorization.
6. **Keep files small.** Split a source file before it passes about 300 lines.

## Install

1. Confirm the toolchain: `rustc --version` must be 1.99 or later.
2. Add the crate by path, with the MySQL driver:
   ```toml
   [dependencies]
   laravel-rust-tenancy-pro = { path = "../laravel-rust-tenancy-pro", features = ["mysql"] }
   ```
3. Build: `cargo build --features mysql`.
4. Register the provider in the application's `with_providers` call:
   ```rust
   use laravel_rust_tenancy_pro::TenancyServiceProvider;
   providers.add(TenancyServiceProvider::new());
   ```
5. Set the environment. The variable names are the `TENANCY_PRO_*` set in `src/config.rs`. The framework's database variables (`DB_CONNECTION`, `DATABASE_URL`) set the central database. Full list: [INSTALLATION.md](INSTALLATION.md#3-configure-the-environment).

## Verify the install

Run these from the crate root and paste the real `test result:` lines:

```
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
```

A passing build with only `TenancyServiceProvider::new()` is correct: tenant routes answer 404 until an HTTP resolver is added.

## Public API (names verified in `src/lib.rs`)

| Item | Use |
|---|---|
| `TenancyServiceProvider::new()` | register tenancy and validate configuration at boot |
| `TenancyServiceProvider::with_http(resolver, tenancy)` | serve tenant requests |
| `TenantConnection::from_config(&config)` | build the per-tenant connection layer |
| `TenancyConfig` | the typed `TENANCY_PRO_*` settings |
| `TenantId`, `TenantStatus`, `Tenant` | tenant identity and state |
| `Domain`, `CentralDomains` | normalized hosts and the central host set |
| `ResolverKind`, `TenantResolver`, `RequestParts` | how a tenant is picked from a request |
| `TenantRegistry` | bounded, cached tenant lookup |
| `PoolBudget`, `PoolLease`, `PoolLimits` | connection budget and leases |
| `Secret` | a credential that is never printed |
| `ModuleCatalog`, `TenantModules` | the module set each tenant may use |
| `MigrationStatus`, `Target` | pending or orphaned migrations |

Confirm any name in the crate's `src/lib.rs` before you use it. If a name is missing there, it does not exist in this version.

## Common tasks

- **Serve tenant requests:** build a `TenantResolver` for your host scheme, then `with_http(resolver, tenancy)`. See [GUIDE.md](GUIDE.md#first-steps).
- **Add a module to a tenant:** change the tenant's module set through `TenantModules`. The migrations of enabled modules apply to that tenant only.
- **Check a tenant:** `tenancy:check` reports pending work for one tenant, using a backend your application supplies.
- **Run a tenant's migrations:** `tenant:migrate`, against the same backend.

## What is not built yet

Read [ROADMAP.md](ROADMAP.md) before you promise a feature. In particular:

- Per-tenant log isolation is an open owner question. Do not describe logs as isolated.
- Tenant queues, cache keys and mail are in review.
- The live MySQL tests need Docker Desktop running.

## Where to look

| Question | File |
|---|---|
| What is isolated, and the rules for tenant code | [ISOLATION.md](ISOLATION.md) |
| Why a decision was made | [DECISIONS/](DECISIONS/README.md) |
| How the parts fit | [ARCHITECTURE.md](ARCHITECTURE.md) |
| Where code lives | [STRUCTURE.md](STRUCTURE.md) |
| Security boundaries | [SECURITY.md](SECURITY.md) |
| Contribution rules | [../CONTRIBUTING.md](../CONTRIBUTING.md) |
