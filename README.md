<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo-dark-transparent.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/logo-light-transparent.svg">
    <img alt="TenancyPro for Laravel Rust" src="assets/brand/logo-light-transparent.svg" width="560">
  </picture>
</p>

<p align="center">
  <strong>Database-per-tenant multitenancy for Laravel Rust.</strong><br>
  One application. Many businesses. No shared data.
</p>

<p align="center">
  <strong>Early access.</strong> MySQL is the supported engine. SQLite and PostgreSQL are behind features and documented as early. No production guarantee yet.
</p>

<p align="center">
  <a href="docs/AGENT-SETUP.md">AI agent runbook</a> ·
  <a href="docs/MIGRATE-EXISTING-APP.md">Existing apps</a> ·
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
  <img alt="laravel-rust 0.4.0" src="https://img.shields.io/badge/laravel--rust-0.4.0-red">
  <img alt="license MIT" src="https://img.shields.io/badge/license-MIT-green">
</p>

---

## Quick start for AI agents

Give your agent these files, in this order:

1. [`docs/AGENT-SETUP.md`](docs/AGENT-SETUP.md): the runbook. New app or existing app, Cargo.toml, `.env`, provider, MySQL wiring, first tenant, checks, troubleshooting.
2. [`docs/MIGRATE-EXISTING-APP.md`](docs/MIGRATE-EXISTING-APP.md): only for an app that already has data. Audit, migration split, moving data into tenant #1, cut-over, rollback.
3. [`docs/AI-GUIDE.md`](docs/AI-GUIDE.md): rules, public API names, what is not built yet.
4. [`AGENTS.md`](AGENTS.md) and [`CLAUDE.md`](CLAUDE.md): the project's contract for agents working in this repository.
5. [`llms.txt`](llms.txt): one line per doc, for an agent that needs to pick the right page.

Rules an agent must keep: verify each framework call in the `laravel-rust` 0.4.0 source before using it; never run tenant work on the central database; never print a password.

### New app, about 60 seconds

```shell
# 1. Add the two dependencies (AGENT-SETUP step 2)
# 2. Put the TENANCY_PRO_* and DB_* variables in .env (AGENT-SETUP step 3)
cargo check
cargo run -- migrate        # central tables
# 3. Wire the MySQL ports and with_http (AGENT-SETUP step 6)
cargo run -- tenancy:check  # exits 0 once the ports are registered
```

Until step 3 is done, the tenant routes answer 404 and the tenancy commands fail without writing anything.

### Existing app, about 10 minutes of reading and one rehearsal

1. Read [`docs/MIGRATE-EXISTING-APP.md`](docs/MIGRATE-EXISTING-APP.md) section 1 (the audit) and fix any blocking finding.
2. Follow [`docs/AGENT-SETUP.md`](docs/AGENT-SETUP.md) steps 1 to 6 to wire the crate.
3. Split migrations and make the old data tenant #1 on a copy of the database (MIGRATE steps 2 to 4).
4. Rehearse the cut-over and the rollback on that copy before production.

---

> **Status: in development.** The framework integration, configuration, module catalog, migrations, pools, tenant identity, secrets, the request path and the isolation design (ADR-0004) are built and tested in unit and in-process tests. The MySQL backend is in `src/mysql/` behind the `mysql` feature. The live MySQL integration tests need a running server. Default (shared-database) mode is not served yet (ADR-0006). See the [roadmap](docs/ROADMAP.md) for exactly what is done.

---

## Why it exists

| Problem in a shared database | What TenancyPro does |
|---|---|
| One bug or one bad query can expose every customer's data | Each tenant has its own database and its own connection scope |
| Every customer gets every module, even ones they did not buy | A tenant runs only the migrations and routes of the modules it has enabled |
| An unknown host quietly uses the default database | A request with no tenant is refused. Central fallback is off, and strict mode refuses it |
| Credentials leak into logs and debug output | Passwords are a `Secret`, always shown as `[redacted]` |
| A bad setting is found in production | Invalid `TENANCY_PRO_*` values stop the application at boot |

## How it fits together

```
 request ──► tenant resolver ──► tenant backend (domain -> tenant id) ──► tenant loader
                                                                              │
                    ┌─────────────────────────────────────────────────────────┘
                    ▼
        pool budget (bounded) ──► db::using_connection(tenant:<id>) ──► your handler
                                                                              │
                                       central database is never used here
```

- **Resolver:** finds the tenant from the domain, a path segment or a header. Chosen in code with `resolver::build(ResolverKind, header)`.
- **Backend and loader:** map the host to a tenant id, then load the tenant record. The MySQL implementations read the central tables.
- **Pools:** per-tenant connection pools under a global budget (`TENANCY_PRO_POOL_*`, `TENANCY_PRO_MAX_ACTIVE_POOLS`).
- **Context:** the request runs inside the framework's scoped default connection, so the tenant's queries go to the tenant's database.

The tenant registry (a bounded cache, `src/registry/`) sits in front of the central lookup in `InitializeTenancy`, so a request that resolves a tenant reads the central tables only on a cache miss. Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full picture.

## Features

| Cargo feature | Enables | Pulls in |
|---|---|---|
| *(none, default)* | configuration types, module catalog, resolver, pools, identifiers, secrets, ports and their in-memory tests | no framework |
| `laravel` | provider, middleware, route groups, console commands, session guard, configuration section | `laravel-rust` with `database-mysql` |
| `mysql` | the MySQL implementations of the ports: backend, loader, admin, seed ledger, backup connections (`src/mysql/`) | `laravel` and `laravel-rust-database` |
| `sqlite` | one SQLite file per tenant (ADR-0009) | `laravel-rust/database-sqlite` |
| `postgres` | per-tenant PostgreSQL role (ADR-0010) | `laravel` and `laravel-rust/database-postgres` |
| `redis` | the Redis cache store used by the crate's tests only | `laravel` and `laravel-rust/redis` |
| `central-console` | the package-owned central test console (ADR-0011), off unless enabled at runtime | `laravel` |

## Commands

Registered by `TenancyServiceProvider` (`src/commands.rs`, `src/commands/`). Run them as `cargo run -- <command>` or `laravel <command>`.

| Command | Arguments | Purpose |
|---|---|---|
| `tenant:migrate` | `--domain=<host> [--dry-run]` | run pending tenant migrations for one tenant |
| `tenancy:check` | `[--domain=<host>]` | report pending migrations and seeders. Read only |
| `tenant:seed` | `--domain=<host> --module=<key>` | run a module's seeders once per tenant |
| `tenant:create` | `<id> --domain=<host> --database=<name> [--username=<user> --password-file=<file>] [--host=<host>]` | register a tenant (inactive) and provision its database. `--password-file` is optional; with `--username` it is required, and without `--username` it is refused |
| `tenant:list` | none | list tenants |
| `tenant:show` | `<id>` | show one tenant |
| `tenant:drop` | `<id> --confirm=<id>` | drop a tenant that is not active |
| `tenant:migrate-status` | `[<id>]` | migration status per tenant, every tenant without an id |
| `tenant:activate` | `<id> [--connection=<name>]` | switch a tenant on. Partial: no recorded run |
| `tenant:suspend` | `<id> [--connection=<name>]` | switch a tenant off. Partial: no recorded run |
| `tenant:maintenance` | `on`, `off` or `status` with `<id>`, `--all` or `--central`; `on` needs `--confirm` | maintenance (503) for one tenant, all tenants or the central app. Partial: no recorded run |
| `tenant:module:enable` | `<id> <module> [--by=<actor>]` | enable a module and what it requires. Does not migrate or seed. Partial: no recorded live run |
| `tenant:module:disable` | `<id> <module>` | disable a module; refused while another enabled module requires it. Keeps data. Partial: no recorded live run |
| `tenant:schedule-drop` | `<id> --confirm=<id> [--days=N] [--cancel]` | schedule a deletion after a grace period (`--days` defaults to 30). `--confirm` is required unless `--cancel`. Partial: no recorded run |
| `tenant:purge-due` | `[--execute] [--no-backup]` | list tenants whose grace period ended. A dry run unless `--execute`; `--execute` backs each up first unless `--no-backup`. Partial: no recorded run |
| `tenant:backup` | `<id>` | dump a tenant database to `TENANCY_PRO_BACKUP_DIR` |
| `tenant:restore` | `<id> <file> --confirm=<id> [--force] [--allow-routines] [--live] [--no-backup]` | restore a tenant database from a dump. `--confirm` must repeat the tenant id. An active tenant needs `--live`, and `--no-backup` is refused with `--live` |
| `tenancy:server-list` | none | list database servers, one line each, without credentials |
| `tenancy:server-show` | `<host[:port]>` | show one server, its roles and its tenants |
| `tenancy:server-status` | none | check the servers. Exits 1 when a check fails |

The commands need the ports registered by the application. Without them they fail and write nothing. Each command's test is named in [COMMANDS_PARITY](docs/COMMANDS_PARITY.md).

## Isolation options

- **Per-tenant database user** (ISO-DBUSER-001, ADR-0005): opt in. A tenant connects as its own MySQL user, with grants limited to its database. The access-denied canary passed against MySQL 8.4 (live part `#[ignore]`d).
- **SQLite tenants** (ADR-0009): feature `sqlite`; each tenant routes to its own file. Proven by `examples/basic` and `tests/sqlite_isolation.rs`.
- **PostgreSQL role** (ADR-0010): feature `postgres`, opt in. Unit tested, and the live canary passed against `postgres:16` (16.16) on 2026-12-21 as recorded in `CHANGELOG.md`. PostgreSQL 13 and 14 have not been run.

## Environment

Read by code (`src/config.rs` and the modules named):

| Variable | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_ENABLED` | `true` | read by `InitializeTenancy::from_config`; when `false` the tenancy middleware answers every request with 404 |
| `TENANCY_PRO_STRICT_MODE` | `true` | strict mode: refuses unsafe session settings and fallback |
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` | `false` | validated at boot; strict mode refuses `true`. Only with strict mode off does `true` keep the default connection on the central database (`src/provider.rs`). Leave it `false` |
| `TENANCY_PRO_DB_PREFIX` | `tenant_` | validated; not applied to any name |
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | `3` | connections one tenant pool may open |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | `300` | connections all tenant pools may open |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | `100` | tenant pools open at once |
| `TENANCY_PRO_POOL_IDLE_TIMEOUT` | `300` (seconds) | idle time before a tenant pool closes |
| `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | `10` (seconds) | wait for a connection from a tenant pool |
| `TENANCY_PRO_CACHE_TTL` | `300` (seconds) | read by `InitializeTenancy::from_config`: how long a found tenant stays in the request-path registry |
| `TENANCY_PRO_NEGATIVE_CACHE_TTL` | `60` (seconds) | read by `InitializeTenancy::from_config`: the same for a lookup that found no tenant |
| `TENANCY_PRO_CACHE_MAX_ENTRIES` | `10000` | read by `InitializeTenancy::from_config`: entries the registry may hold |
| `TENANCY_PRO_BACKUP_DIR` | none (required for backups) | directory for `tenant:backup` and `tenant:restore`; the commands fail without it |
| `TENANCY_PRO_BACKUP_ROUTINES` | `false` | `true` or `1` makes `tenant:backup` dump stored routines, triggers and events; any other value except `false`, `0` or empty is refused |
| `TENANCY_PRO_MYSQLDUMP` | `mysqldump` | override for the dump program (`src/commands/backup.rs`) |
| `TENANCY_PRO_MYSQL` | `mysql` | override for the mysql client program (`src/commands/backup.rs`) |
| `TENANCY_PRO_CONSOLE` | `false` | enables the central test console (`central-console` feature). Also needs `APP_ENV` exactly `local` or `testing`, and strict mode off |
| `TENANCY_PRO_CONSOLE_HOST` | `127.0.0.1` | host for the central test console; a host name or IP without a port |
| `TENANCY_PRO_RESOLVER` | none | parsed by `ResolverKind::from_str` only; **no code reads it from the environment** |

The framework reads its own variables, including `DB_CONNECTION` (the central connection name), `DATABASE_URL`, and `SESSION_DRIVER` (must be `database` in strict mode). See [AGENT-SETUP](docs/AGENT-SETUP.md) step 3 for the full example.

## Quick start (code)

Add both dependencies. The crate is used by path (`<CRATE_PATH>` is the directory that holds this `Cargo.toml`):

```toml
[dependencies]
laravel-rust = { version = "0.4.0", default-features = false, features = ["database-mysql"] }
laravel-rust-tenancy-pro = { path = "<CRATE_PATH>", features = ["mysql"] }
```

Register the provider. This validates configuration at boot and adds tenancy to your application:

```rust
use std::process::ExitCode;

use laravel::Application;
use laravel_rust_tenancy_pro::TenancyServiceProvider;

fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(TenancyServiceProvider::new());
        })
        .run()
}
```

With only `TenancyServiceProvider::new()`, every tenant route answers 404 by design. To serve tenant requests, wire the MySQL backend and `with_http`, as described in [docs/AGENT-SETUP.md](docs/AGENT-SETUP.md) step 6.

The full install steps, including the environment file, are in [docs/INSTALLATION.md](docs/INSTALLATION.md).

### Runnable example

`examples/basic` uses the crate by path (`laravel-rust-tenancy-pro = { path = "../..", features = ["mysql", "sqlite"] }`). Its tenants are SQLite files, so it needs no database server; the `mysql` feature is enabled but no MySQL connection is made:

```shell
cd examples/basic
cargo run    # two tenants, one request each, plus an unknown domain (404)
cargo test   # tests/run.rs
```

Recorded run: `cargo test` in `examples/basic` passed, one test (`tests/run.rs`). The recorded `cargo run` output is in [examples/basic/README.md](examples/basic/README.md). Port 9191 must be free.

## Documentation

| Read | For |
|---|---|
| [AI agent runbook](docs/AGENT-SETUP.md) | step-by-step setup for an agent or a person |
| [Existing app migration](docs/MIGRATE-EXISTING-APP.md) | converting a single-database app to multi-tenant |
| [Installation](docs/INSTALLATION.md) | adding the crate, the environment file, the first run |
| [Usage guide](docs/GUIDE.md) | everyday tasks, configuration, troubleshooting |
| [AI guide](docs/AI-GUIDE.md) | rules and API names for AI coding assistants |
| [llms.txt](llms.txt) | index of every doc, for LLM agents |
| [Roadmap](docs/ROADMAP.md) | what is done, what is in progress, what is planned |
| [Contributing](CONTRIBUTING.md) | how to build, test and send a change |
| [Security](SECURITY.md) | how to report a vulnerability |
| [Changelog](CHANGELOG.md) | what changed in each version |
| [Releasing](docs/RELEASING.md) | release, Pages and CI workflows for the maintainer |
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
cargo clippy --all-targets --features redis -- -D warnings
```

The `redis` feature builds the Redis cache store tests; its live test stays ignored without a server. The example application is in `examples/basic` (`cd examples/basic && cargo test`).

The MySQL integration tests are `#[ignore]`d and need a running server. Start Docker Desktop, then run `cargo test --features mysql -- --ignored`.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before opening a change. Tenant isolation is the non-negotiable rule: a change that can route tenant data to the wrong database will not be merged.

## License

MIT, as declared in [Cargo.toml](Cargo.toml).
