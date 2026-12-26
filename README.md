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
  <strong>Beta: 0.1.0-beta.1.</strong> MySQL and MariaDB are the most tested engines. SQLite and PostgreSQL are behind features. The API may still change before 0.1.0.
</p>

<p align="center">
  <a href="docs/INSTALLATION.md">Install</a> ·
  <a href="docs/GUIDE.md">Usage guide</a> ·
  <a href="docs/AGENT-SETUP.md">AI agent runbook</a> ·
  <a href="docs/ROADMAP.md">Roadmap</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="CONTRIBUTING.md">Contribute</a> ·
  <a href="https://rahee554.github.io/LaravelRustTenancyPro/">Website</a>
</p>

<p align="center">
  <img alt="status: beta" src="https://img.shields.io/badge/status-beta-orange">
  <img alt="Rust 1.99+" src="https://img.shields.io/badge/rust-1.99%2B-blue">
  <img alt="laravel-rust 0.5.0" src="https://img.shields.io/badge/laravel--rust-0.5.0-red">
  <img alt="license MIT" src="https://img.shields.io/badge/license-MIT-green">
</p>

---

## What it is

TenancyPro gives a Laravel Rust application one database per tenant. Each tenant's data lives in its own database, and a request runs on that tenant's connection only. A request with no valid tenant is refused. It never falls back to the central database.

Tenant modules are part of the design. A tenant runs only the migrations of the modules it has enabled.

## Install

```toml
[dependencies]
laravel-rust = { version = "0.5.0", default-features = false, features = ["database-mysql"] }
laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["mysql"] }
```

Use the exact version `0.1.0-beta.1`. Cargo does not pick a pre-release for `"0.1"`.

Requirements: Rust 1.99 or newer (edition 2024) and `laravel-rust` 0.5.0.

## Quick start

1. Add the dependencies above.
2. Put the `TENANCY_PRO_*` and database settings in `.env`. See [Installation, step 3](docs/INSTALLATION.md#3-configure-the-environment).
3. Register the provider. `TenancyServiceProvider::new()` alone answers every tenant route with 404. Add `with_http` with a resolver and a tenant connection to serve tenant requests:

   ```rust
   providers.add(TenancyServiceProvider::new().with_http(resolver, connection));
   ```

4. Run `cargo run -- tenancy:check`. It exits 0 once the setup is right.

The full steps are in [docs/INSTALLATION.md](docs/INSTALLATION.md). A working application is in [examples/basic](examples/basic): two SQLite tenants, one request each, and no database server needed.

Using an AI coding agent? Start with [docs/AGENT-SETUP.md](docs/AGENT-SETUP.md). It is the runbook for a new or existing app.

## Features

| Area | What you get |
|---|---|
| Isolation | One database per tenant. Tenant requests use the tenant's connection only. Central fallback is off, and strict mode refuses it. |
| Resolvers | `domain`, `subdomain`, `path`, `header`, `query` and `origin` (`TENANCY_PRO_RESOLVER`). |
| Engines | MySQL and MariaDB (`mysql`), one SQLite file per tenant (`sqlite`), one PostgreSQL role per tenant (`postgres`). |
| Lifecycle | Create, activate, suspend, maintenance, migrate, seed, modules on and off, scheduled deletion. |
| Backup | `tenant:backup` and `tenant:restore`, full on MySQL and MariaDB. |
| Commands | Tenant and server commands, and `tenant:run` for code that runs once per tenant. |
| Admin Console | A web console for signed-in operators. Off by default. See below. |
| Secrets | Passwords are a `Secret`, printed as `[redacted]`. |

### Cargo features

| Feature | Turns on |
|---|---|
| *(none, default)* | Configuration types, module catalog, resolver, pools and identifiers. No framework needed. |
| `laravel` | The provider, middleware, route groups, console commands and session guard. |
| `mysql` | The MySQL and MariaDB backend. |
| `sqlite` | One SQLite file per tenant. |
| `postgres` | One PostgreSQL role and database per tenant. |
| `admin-console` | The Admin Console. Needs `TENANCY_PRO_ADMIN=true` at run time too. |
| `central-console` | The test page inside the Admin Console, for development. Includes `admin-console` and `sqlite`. |
| `testing` | Throw-away SQLite tenants for your own tests. Use it in `[dev-dependencies]` only. |
| `redis` | Redis for the `tenant` cache store. |

## Commands

Registered by `TenancyServiceProvider`. Run them as `cargo run -- <command>`.

| Command | Purpose |
|---|---|
| `tenancy:install [--engine=mysql\|mariadb\|sqlite\|postgres]` | Set up a new application. |
| `tenancy:check` | Report pending migrations and seeders. Read only. |
| `tenant:create <id> --domain=<host> --database=<name>` | Register a tenant, inactive, and make its database. |
| `tenant:list`, `tenant:show <id>` | List tenants, or show one. |
| `tenant:activate <id>`, `tenant:suspend <id>` | Switch a tenant on or off. |
| `tenant:maintenance on\|off\|status` | Every address of the tenant leads to its maintenance page with your message. Also for all tenants or the central app. |
| `tenant:migrate <id>\|--domain=<host>\|--all`, `tenant:migrate-status`, `tenant:seed` | Migrations and seeders per tenant. |
| `tenant:module:enable`, `tenant:module:disable` | Turn a module on or off for one tenant. Disabling keeps the data. |
| `tenant:module:rules [<module>=always\|default\|request ...] [--save]` | Show or change which modules tenants get. |
| `tenant:module:type <id> <type> [--save]` | Give a tenant one of the types in your [module file](docs/MODULES.md). It only adds modules. |
| `tenant:module:check`, `tenant:module:plan [--save]` | Compare tenants with the module file, and show or turn on what is missing. |
| `tenant:backup <id>`, `tenant:restore <id> <file> --confirm=<id>` | Back up and restore one tenant database. |
| `tenant:schedule-drop <id> --confirm=<id>`, `tenant:purge-due` | Delete after a grace period. |
| `tenant:drop <id> --confirm=<id> --now [--no-backup]` | Back up and drop a tenant that is not active, at once. Without `--now` it drops nothing and names `tenant:schedule-drop`. |
| `tenant:rollout` | Migrate tenants in steps, with pause, resume and cancel. |
| `tenant:run COMMAND` | Run a registered handler once per tenant. |
| `tenancy:server-*` | List, show, check and manage database servers. Never prints credentials. |

The full list, with arguments, is in [docs/GUIDE.md](docs/GUIDE.md). Each command's test is named in [docs/COMMANDS_PARITY.md](docs/COMMANDS_PARITY.md).

## Admin Console

The Admin Console is off by default. It answers only on the central domain set by `TENANCY_PRO_ADMIN_HOST`, and only to signed-in operators. Operators sign in with a single-use link and a one-time code. Three roles: viewer, operator and owner.

It needs `TenancyAdminProvider`, and these settings:

| Setting | Meaning |
|---|---|
| `TENANCY_PRO_ADMIN=true` | Turns the console on. Off by default. |
| `TENANCY_PRO_ADMIN_HOST` | The central domain it answers on. |
| `TENANCY_PRO_ADMIN_TOKEN` | A secret of 64 hex digits. Make one with `tenancy:admin-token`. |
| `TENANCY_PRO_ADMIN_DANGEROUS=true` | Turns on restore, deletion, central migrations and stored database root logins in the console. Off by default. |
| `TENANCY_PRO_ROOT_KEY` | Optional. `base64:` and 32 random bytes, a key that encrypts a stored database root login. Without it `APP_KEY` does. |
| `TENANCY_PRO_ADMIN_ALLOW_IPS` | Allowed client addresses. Empty means loopback only. Required outside `APP_ENV` `local` or `testing`. |

Roles: a viewer reads, an operator changes tenants (maintenance, suspend, backup, migrate), and an owner also creates and renames tenants, manages domains, and sees the audit log and sessions. The test page needs an owner. The other settings are in [docs/GUIDE.md](docs/GUIDE.md).

## Environment

The main settings. The full list is in [docs/GUIDE.md](docs/GUIDE.md).

| Variable | Default | Meaning |
|---|---|---|
| `TENANCY_PRO_ENABLED` | `true` | When `false`, every `web` and `api` route answers 404. |
| `TENANCY_PRO_STRICT_MODE` | `true` | Refuses unsafe session settings and fallback. |
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` | `false` | Keep it `false`. Strict mode refuses `true`. |
| `TENANCY_PRO_RESOLVER` | `domain` | Which resolver finds the tenant. An unknown name stops boot. |
| `TENANCY_PRO_BASE_DOMAINS` | empty | Base domains for the `subdomain` resolver. |
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | `3` | Connections one tenant pool may open. |
| `TENANCY_PRO_DATABASE_IDENTITY` | `false` | `true`: a tenant uses only a database that is marked as its own. Run `tenant:mark --all --apply` first if you have tenants |
| `TENANCY_PRO_CACHE_BACKEND` | unset | What the `tenant` cache store uses: `memory`, `database` or `redis`. See [the guide](docs/GUIDE.md#keep-each-tenants-cache-apart-cache_storetenant). |
| `TENANCY_PRO_TENANT_CACHE_STORES` | empty | More cache stores used with `TenantCache`, cleared when a tenant id is used again. |
| `TENANCY_PRO_CACHE_WORKER_KEYS` | `false` | `true` lets queue workers keep their own keys in the central entries of that store. |
| `TENANCY_PRO_BACKUP_DIR` | `storage/tenants/<id>/backups/` | Where backups go. |
| `TENANCY_PRO_ERROR_LOG` | `true` | Keeps the error log. |

The framework reads its own variables too, including `DB_CONNECTION`, `DATABASE_URL` and `SESSION_DRIVER`. In strict mode `SESSION_DRIVER` must be `database`.

## Known limits of this beta

- A restore on MySQL or MariaDB can leave tables made after the backup.
- Restore and scheduled deletion have fixes under review. Test them on a copy first.
- Moving a tenant to another engine (`tenant:convert`, `tenant:copy`): run live between SQLite, MariaDB 10.4 and PostgreSQL 17 with a table of 100,000 rows, on Windows. Not run on MySQL 8. Tenants on a server from `tenancy:server-add` cannot be moved, and free disk space is not checked.
- The default shared-database mode is not served (ADR-0006).
- Backup and restore of PostgreSQL tenants is experimental: findings of a review are not confirmed as fixed. Use `pg_dump` for data you need.
- Shared-database mode is experimental.
- PostgreSQL 13 and 14 have not been run.

The full list of changes is in [CHANGELOG.md](CHANGELOG.md).

## Documentation

| Read | For |
|---|---|
| [Installation](docs/INSTALLATION.md) | Adding the crate, the environment file, the first run |
| [Usage guide](docs/GUIDE.md) | Everyday tasks, configuration, troubleshooting |
| [Modules and types of tenant](docs/MODULES.md) | One JSON file that says which tenant gets which tables and columns |
| [AI agent runbook](docs/AGENT-SETUP.md) | Step-by-step setup for an agent or a person |
| [Existing app migration](docs/MIGRATE-EXISTING-APP.md) | Turning a single-database app into a multi-tenant one |
| [AI guide](docs/AI-GUIDE.md) | Rules and API names for AI coding assistants |
| [Tenant isolation](docs/ISOLATION.md) | What is isolated per tenant, and the rules for tenant code |
| [Changelog](CHANGELOG.md) | What changed in each version |
| [Roadmap](docs/ROADMAP.md) | What is done, in progress and planned |
| [llms.txt](llms.txt) | An index of every doc, for LLM agents |
| [Decisions](docs/DECISIONS/README.md) | Architecture decision records |
| [Security](SECURITY.md) | How to report a vulnerability |
| [Contributing](CONTRIBUTING.md) | How to build, test and send a change |

## Development

Run these from the crate root:

```
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
```

Most MySQL integration tests need a running server. They are marked `#[ignore]`. Start a server, then run `cargo test --features mysql -- --ignored`.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) first. Tenant isolation is the rule that matters most: a change that can route tenant data to the wrong database will not be merged.

## License

MIT, as declared in [Cargo.toml](Cargo.toml).
