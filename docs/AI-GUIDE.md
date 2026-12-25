# AI guide: install and use laravel-rust-tenancy-pro

This page is for AI coding assistants (Claude Code, Codex, Cursor, Copilot and others) working in an application that uses laravel-rust-tenancy-pro, or in this crate itself. Human readers should use [INSTALLATION.md](INSTALLATION.md) and [GUIDE.md](GUIDE.md).

Reading order for an agent:
1. This file (rules, API names, what is not built).
2. [AGENT-SETUP.md](AGENT-SETUP.md): the runbook for a new or existing app, step by step.
3. [MIGRATE-EXISTING-APP.md](MIGRATE-EXISTING-APP.md): only when converting an app that already has data.
4. The index for all docs: [../llms.txt](../llms.txt).

Status of this page: targets `laravel-rust` 0.5.0. The framework 0.5.0 changes (job dispatch returns `Option<JobId>`, automatic retry of writes after a lost connection, IPv6 `/64` rate limits, `APP_LOCALE`) are documented here and in `docs/INSTALLATION.md`. The 0.4.0 source check was done on 2026-12-20; the 0.5.0 build and test results are not recorded in this page.

## Rules to follow first

1. **Verify every framework API against the source.** The framework is `laravel-rust` 0.5.0 (the crate targets it). Find it in the cargo registry (`~/.cargo/registry/src/index.crates.io-*/laravel-rust-*-0.5.0`) and cite `file:line`. Never guess a method name.
2. **Never route tenant work to the central database.** A request, job or command with no tenant must be refused, not run centrally.
3. **Never print credentials.** Tenant passwords are `Secret`. Do not log, `Debug`-print or serialize them. Do not put a password in argv: `tenant:create` reads it from `--password-file` (with `--username`, the user must already exist: the command stores its login and does not create it. With neither flag, the crate makes no user unless `DbUserSettings` is enabled).
4. **Do not claim a result you did not see.** Run the commands and quote the real output. Mark anything that did not run as not verified.
5. **Do not push, publish or merge** without the owner's explicit authorization.
6. **Keep files small.** Split a source file before it passes about 300 lines.
7. **Do not set variables the crate does not read.** See "Not read by code" below.

## Install (summary; the full steps are in AGENT-SETUP.md)

1. Confirm the toolchain: `rustc --version` must be 1.99 or later.
2. Add the framework and the crate, with the MySQL features:
   ```toml
   [dependencies]
   laravel-rust = { version = "0.5.0", default-features = false, features = ["database-mysql"] }
   laravel-rust-tenancy-pro = { version = "0.1.0-beta.1", features = ["mysql"] }
   ```
3. Register the provider in `with_providers`:
   ```rust
   use laravel_rust_tenancy_pro::TenancyServiceProvider;
   providers.add(TenancyServiceProvider::new());
   ```
4. Wire the MySQL backend and `with_http` (AGENT-SETUP step 6). A provider without `with_http` answers every tenant route with 404.
5. Set the environment. Names and defaults are in AGENT-SETUP step 3 and in `src/config.rs`.

## Verify the install

Run these from the crate root and paste the real `test result:` lines:

```
cargo fmt --all -- --check
cargo clippy --all-targets --features mysql -- -D warnings
cargo test --features mysql
cargo test
```

Live MySQL tests are `#[ignore]`d and need a server: `cargo test --features mysql -- --ignored`.

For an app, `cargo run -- tenancy:check` exits 0 when the wiring is complete (AGENT-SETUP step 7).

## Public API (names verified in `src/lib.rs` and the modules it exports)

| Item | Path | Use |
|---|---|---|
| `TenancyServiceProvider::new()` | root | register tenancy and validate configuration at boot |
| `TenancyServiceProvider::with_http(resolver, tenant_connection)` | root | serve tenant requests |
| `TenantConnection::from_config(&TenancyConfig)` | root | the per-tenant connection layer (shares one `PoolBudget`) |
| `TenancyConfig`, `TenancyConfig::from_env(&Env)` | `config` | the typed `TENANCY_PRO_*` settings |
| `InitializeTenancy::new(resolver, backend, loader, header)` | `middleware` | the resolver step |
| `resolver::build(ResolverKind, header)`, `resolver::build_with(kind, header, proxies, &ResolverOptions)`, `ResolverKind` | `resolver` (`build` and `build_with` also at root) | choose the tenant resolver in code |
| `TenantId`, `TenantStatus`, `Tenant` | root | tenant identity and state (`Active` is the only servable status) |
| `Domain`, `CentralDomains` | root | normalized hosts and the central host set |
| `TenantRegistry` | `registry` | bounded, cached tenant lookup. Used by the request-path middleware (`src/middleware/resolution.rs`) |
| `PoolBudget`, `PoolLease`, `PoolLimits` | `pool` | connection budget and leases |
| `Secret` | root | a credential that is never printed |
| `ModuleCatalog`, `ModuleSpec`, `TenantModules`, `CORE` | root | the module set each tenant may use |
| `ModuleMigrations` | root | tenant migration sets per module (laravel feature) |
| `AppModules`, `ModuleFileError`, `TenantType`, `TenantTypes` | root | modules, migrations, seeders and types of tenant from one JSON file (laravel feature for the first two) |
| `current_modules`, `modules_of` | `module_store` | ask in code which modules a tenant has |
| `ModuleGate` | `visibility` | 404 for the routes of a module the tenant lacks |
| `ModuleSeeders`, `SeedLedger` | root | per-module seeders and the seed ledger |
| `TenancyBackend`, `BackendError` | root | the port the migration commands use |
| `MysqlBackend`, `MysqlSettings`, `ServerDefaults`, `MysqlTenantLoader`, `MysqlTenantAdmin`, `MysqlTenantConnections`, `MysqlSeedLedger` | `mysql` | the MySQL implementations of the ports (feature `mysql`) |
| `TenantScope`, `CentralScope` | `scope` | proof of one resolved tenant. `CentralScope` has no public constructor |
| `TenantCache`, `RepositoryBackend` | `cache` | tenant-namespaced cache keys |
| cache stores `tenant` and `central`, `in_central_cache`, `CentralCache`, `cache::configure` | `cache` | `CACHE_STORE=tenant` with `TENANCY_PRO_CACHE_BACKEND`: framework cache, locks, rate limits and password resets per tenant (laravel feature) |
| `TenantJob`, `TenantJobRuntime`, `TenantLoader` | `queue` | tenant jobs on the worker |
| `spawn`, `stream`, `hold`, `within_tenant`, `current_tenant`, `marked_tenant`, `NoTenant` | `tenancy` | keep or enter the tenant in tasks, streamed bodies, commands and `failed` hooks (laravel feature) |
| `TenantDisk`, `tenant_disk` | `storage` | per-tenant file storage |
| `TenantMailers`, `tenant_mailer_config` | `mail` | tenant mail helpers (not wired by the provider) |
| `DatabaseMode`, `DatabasePlacement`, `DatabaseModePolicy`, `DefaultConnection` | root | dedicated or default placement types |
| `TenantSessionGuard` | root (laravel feature) | binds a session to its tenant |
| `UniversalMarker`, `UniversalRule`, `tenant_only`, `central_only`, `universal_split`, `universal_no_data` | `routes` (rule at root) | route groups by scope |

Confirm any name in `src/lib.rs` before you use it. If a name is not there, it does not exist in this version.

## Common tasks

- **Serve tenant requests:** AGENT-SETUP steps 4 and 6. Build `InitializeTenancy` and call `with_http(resolver, tenant_connection)`.
- **Create a tenant:** `tenant:create <id> --domain=<host> --database=<name> [--username=<user> --password-file=<file>]`. The tenant starts `inactive`.
- **Activate or suspend a tenant:** `tenant:activate <id>`, `tenant:suspend <id>`.
- **Enable or disable a module for a tenant:** `tenant:module:enable <id> <module>`, `tenant:module:disable <id> <module>` (core is implicit). Neither migrates or seeds. See AGENT-SETUP step 9.
- **Migrate a tenant:** `tenant:migrate <id> [--dry-run]`, `tenant:migrate --domain=<host>`, or `tenant:migrate --all` (one line per tenant; exits 1 when one failed).
- **Rules for modules:** `tenant:module:rules [<module>=always|default|request ...] [--save]`. Without `--save` it only shows.
- **Different tables or columns for each kind of tenant:** one JSON file, `AppModules::from_json`. Read [MODULES.md](MODULES.md) first; its example is what the tests run. Every tenant migration must be named in the file, in the order of the names. Never rename a migration file that has run.
- **Create a tenant of a type:** `tenant:create <id> --domain=<host> --type=<type>`. Change it: `tenant:module:type <id> <type>` shows the plan, `--save` stores it.
- **After a change of the module file:** `tenant:module:check`, then `tenant:module:plan` (`--save` turns missing modules on), then migrate.
- **Before you read a table or column of a module:** `current_modules().await?.allows("<module>")` or `ModuleGate`.
- **Seed a tenant:** `tenant:seed --domain=<host> --module=<key>`. Runs once per tenant (ledger).
- **Check a tenant:** `tenancy:check [--domain=<host>]`. Read only.
- **List, show, drop:** `tenant:list`, `tenant:show <id>`, `tenant:drop <id> --confirm=<id> --now` (the tenant must not be active; a backup is made first, unless `--no-backup`). Without `--now` nothing is dropped: prefer the scheduled drop below.
- **Schedule a drop:** `tenant:schedule-drop <id> --confirm=<id> [--days=N]` (`--confirm` is required, except with `--cancel`), then `tenant:purge-due [--execute] [--no-backup]`. `--execute` needs no `--confirm`. It skips an active tenant (and cancels its schedule) and the central database.
- **Back up and restore:** `tenant:backup <id>` and `tenant:restore <id> <file> --confirm=<id> [--force] [--allow-routines] [--live] [--no-backup]`. MySQL and MariaDB; SQLite: tested on real files (13 tests). PostgreSQL: in progress, not tested yet. They need a registered `TenantEngine` (`with_http` registers it; else `app.instance(TenantEngine::MySql)`), or a `BackupEngine`; there is no default. For PostgreSQL register `BackupEngine::Postgres(PgBackup)`; after a PostgreSQL restore that was cut off use `tenant:restore <id> --put-back --confirm=<id>`. Files go to `storage/tenants/<id>/backups/`, or to `TENANCY_PRO_BACKUP_DIR` when set. From code: `backups::backup`, `backups::restore`. Restore also needs a registered `TenantAdmin`, refuses an active tenant without `--live` (suspend, wait for `TENANCY_PRO_CACHE_TTL`, then restore) and writes a pre-restore backup first (`--no-backup` is refused with `--live`). Routines, triggers and events are off by default: a MySQL backup has them only with `TENANCY_PRO_BACKUP_ROUTINES=true`, restore accepts them only with `--allow-routines`. Either tool is killed after `TENANCY_PRO_BACKUP_TIMEOUT` seconds (default 1800).
- **Convert an existing app:** [MIGRATE-EXISTING-APP.md](MIGRATE-EXISTING-APP.md). Dedicated copy is the only supported path.

## Variables read by code

`TENANCY_PRO_RESOLVER` (read into `TenancyConfig`, validated at boot; the application passes `resolver_kind()` to `resolver::build`), `TENANCY_PRO_ENABLED` (false makes every route in the `web` and `api` groups answer 404, central ones included; routes registered with `Routing::routes` still answer, `src/provider.rs:139-151`), `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` (refused in strict mode, `src/config.rs:89`; when true, `fails_closed` is false and the fail-closed default connection is not installed, `src/database/fail_closed.rs:35-37`), `TENANCY_PRO_DATABASE_IDENTITY` (off by default; when true, a tenant uses only a database marked as its own, `src/identity.rs`; `tenant:mark` marks existing ones), `TENANCY_PRO_CACHE_TTL`, `TENANCY_PRO_NEGATIVE_CACHE_TTL`, `TENANCY_PRO_CACHE_MAX_ENTRIES` (the request-path registry cache, `src/config.rs:75-82`, `src/middleware/resolution.rs:186`), `TENANCY_PRO_STRICT_MODE`, `TENANCY_PRO_POOL_*`, `TENANCY_PRO_MAX_ACTIVE_POOLS`, `TENANCY_PRO_BACKUP_DIR`, `TENANCY_PRO_MYSQLDUMP`, `TENANCY_PRO_MYSQL`, `TENANCY_PRO_PG_DUMP`, `TENANCY_PRO_PG_RESTORE`, `TENANCY_PRO_BACKUP_ROUTINES`, `TENANCY_PRO_BACKUP_TIMEOUT`.

## What is not built yet

Read [ROADMAP.md](ROADMAP.md) before you promise a feature. In particular:

- **Shared-database (`default`) mode is PostgreSQL only and off by default** (`src/shared_database.rs`, ADR-0014). HTTP requests and `SharedDatabase::run` work with it. The `TenantJob` middleware and the `tenant:*` commands that open a tenant database refuse such a tenant. The live test was not run yet.
- **MySQL 8:** `tenant:activate`, `tenant:suspend`, `tenant:module:enable`/`disable` and `tenant:seed` are unit tested and ran live on MariaDB 10.4 (2026-12-24) and MySQL 8.4.13 (2026-12-25), in `tests/agent_setup_wiring/live.rs`.
- **Logs** are tagged with the tenant id and secrets are redacted, but they are not split per tenant. Do not describe logs as isolated.
- **Tenant mail:** helpers and settings exist. The provider does not wire them, and the framework has no per-tenant mailer (ISO-MAIL-001 is blocked, ADR-0007).
- **Queue worker wiring** of `TenantJobRuntime` into the framework worker is app work and was not verified.
- **Not present:** `tenancy:cache-prune`.
- **Live runs** are listed in [TEST-COVERAGE.md](TEST-COVERAGE.md): MySQL 8.4.13 and MariaDB 10.4 (2026-12-25 and 2026-12-24), PostgreSQL 16 (2026-12-21). Those tests are `#[ignore]`d and need a server.

## Where to look

| Question | File |
|---|---|
| Step-by-step setup for an agent | [AGENT-SETUP.md](AGENT-SETUP.md) |
| Converting an existing app | [MIGRATE-EXISTING-APP.md](MIGRATE-EXISTING-APP.md) |
| All docs, one line each | [../llms.txt](../llms.txt) |
| What is isolated, and the rules for tenant code | [ISOLATION.md](ISOLATION.md) |
| Why a decision was made | [DECISIONS/](DECISIONS/README.md) |
| How the parts fit | [ARCHITECTURE.md](ARCHITECTURE.md) |
| Where code lives | [STRUCTURE.md](STRUCTURE.md) |
| Security boundaries | [SECURITY.md](SECURITY.md) |
| Contribution rules | [../CONTRIBUTING.md](../CONTRIBUTING.md) |
