Written for: engineers building and reviewing laravel-rust-tenancy-pro. Facts come from `src/`, `Cargo.toml`, `Cargo.lock` and the laravel-rust 0.3.0 source. Anything not in `src/` is marked (planned).

# Architecture

## Purpose
A Laravel Rust package that gives each tenant its own database, picks the tenant from the request host, and gives each tenant only the ERP modules it has enabled. It ports the behaviour of the PHP package `artflow-studio/tenancy` (see [PHP_ANALYSIS.md](PHP_ANALYSIS.md)) and fixes the weaknesses listed there. Feature status: [FEATURE_PARITY.md](FEATURE_PARITY.md). Commands: [COMMANDS_PARITY.md](COMMANDS_PARITY.md). Decisions: `plan/DECISIONS.md` (D-001 to D-013, F-001, ARCH-002) and `docs/DECISIONS/` (ADR-0001 to ADR-0004, ADR-0006).

Current state (checked against `src/` on 2026-12-20): the domain, identity, module, registry, pool, resolver, middleware, scope, queue, cache, storage, session, broadcasting, logging and per-tenant site code exist and have unit tests; most also have integration tests. With `with_http`, the provider prepends the resolver step and `TenantConnection` to the `web` and `api` groups; without it both groups answer 404. What the crate does **not** ship is a MySQL implementation of its ports: `TenancyBackend`, `TenantLoader`, `TenantAdmin`, `TenantConnections` and `TenantJobRuntime` are traits the application implements (the only `TenancyBackend` in the crate is the test double `src/fake_backend.rs`). The test suite has not run against a live MySQL server: the live tests are `#[ignore]`d (see [TEST-COVERAGE.md](TEST-COVERAGE.md)). The provider registers the central migrations (`tenants`, `domains`, `tenant_modules`) and the commands `tenant:migrate`, `tenancy:check`, `tenant:seed`, `tenant:backup`, `tenant:restore`, `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop` and `tenant:migrate-status`. Scope map: [ROADMAP.md](ROADMAP.md).

## Components
| Component | Responsibility | Path | Status |
|---|---|---|---|
| Host normalization | Parse a host into one canonical key: lowercase, port and trailing dot removed, IDN to punycode (`idna` crate). Rejects wildcards, IP addresses, userinfo, paths, control characters. | `src/domain/` (`mod.rs`, `normalize.rs`, `value.rs`, `error.rs`) | done, unit tests in `src/domain/tests.rs` |
| Central domains | Exact-match set of non-tenant hosts | `src/domain/central.rs` | done (type); no config source: the application builds the set and passes it to the route helpers |
| Tenant identity | `TenantId`, `TenantStatus` (PHP enum values), `DatabaseName` (`[A-Za-z0-9_]{1,64}`), `Tenant`, `TenantDatabase` | `src/tenant.rs` | done, unit tests |
| Secret | Password wrapper; `Debug`/`Display` redact, no `Serialize` | `src/secret.rs` | done, unit tests |
| Module catalog | Module keys, dependencies, cycle check, per-tenant enabled set | `src/modules.rs` | done, unit tests |
| Migration planner | Pending and orphaned migrations; modules still to seed. Pure logic, no DB access. | `src/plan.rs` | done, unit tests |
| Module migrations bridge | Builds one tenant's `Migrations` from its enabled modules; fails closed on an unregistered module | `src/laravel.rs` (feature `laravel`) | done, unit tests; no runner in the crate (B-1): `TenancyBackend::apply_migrations` is supplied by the application |
| Config section | `TenancyConfig` (`TENANCY_PRO_*`), validated by `problems()` | `src/config.rs` (feature `laravel`) | done |
| Service provider | `config`: `discover`; `register`: central migrations (`crate::migrations::register`) and commands (`crate::commands::register`); `boot`: refuses an invalid config. | `src/provider.rs` (feature `laravel`) | done, `tests/provider_boot.rs` |
| Tenant registry + cache | Host to tenant lookup through a caller-supplied loader. Bounded positive and negative `moka` caches with separate TTLs, one loader call per host for concurrent misses, invalidation by tenant or host (a load running during an invalidation is not cached), status check on every lookup. Caches are per process: invalidation is not sent to other instances, the TTL bounds their staleness. | `src/registry.rs` | done, unit tests in `src/registry.rs`; the loader that reads the central DB is application code (`TenantLoader`, `TenancyBackend`) |
| Tenancy middleware | `InitializeTenancy` (resolver step: resolver, `TenancyBackend`, `TenantLoader`) puts a `TenantContext` into the request or answers the canonical 404; `TenantConnection` refuses non-active tenants and runs the handler inside the tenant connection scope | `src/middleware/` (feature `laravel` for the layer) | done, tests in `src/middleware/`; the header, query and origin resolvers are honoured only when the direct peer is a configured trusted proxy (`src/middleware/resolution.rs`) |
| Tenant connection pools | One pool per tenant, bounded by `TENANCY_PRO_POOL_MAX_CONNECTIONS`, `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` and `TENANCY_PRO_MAX_ACTIVE_POOLS`; leased pools are never evicted; an idle pool whose tenant settings changed is unregistered and registered again, a leased one answers 503 until released (D-013) | `src/pool/` | done, unit and HTTP tests; no MySQL run yet (TEST-001) |
| Central migrations | `tenants`, `domains` and `tenant_modules` schema added with `Registrar::migrations().add(...)`; central DB only (D-005) | `src/migrations.rs` (feature `laravel`) | done; not yet run on a live MySQL (FEAT-004-F3) |
| Commands | `tenant:migrate`, `tenancy:check`, `tenant:seed`, `tenant:backup`, `tenant:restore`, `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop`, `tenant:migrate-status`, added with `Registrar::commands()`; thin wrappers over `src/ops/`, storage through the `TenancyBackend`, `TenantAdmin` and `TenantConnections` traits | `src/commands.rs`, `src/commands/`, `src/ops.rs`, `src/ops/`, `src/backend.rs` | done, tested against fakes and a fake process runner; no MySQL backend ships (the `mysqldump` and `mysql` runner for backup and restore does ship) |
| Identifier validation | Single validator and quoting for database identifiers spliced into SQL (SEC-001) | `src/identifiers.rs` | done (SEC-001 closed) |
| Tenant scope | `TenantScope` is required by tenant-owned code and cannot be forged; `CentralScope` is a different type (ISO-SCOPE-001) | `src/scope.rs`, `tests/ui/` | done, compile-fail tests |
| Database mode | `default` (shared main DB, row-scoped) or `dedicated` (`tenant:<id>` connection), stored per tenant (ADR-0006) | `src/database_mode.rs` | done as pure logic, `tests/database_mode.rs`; not wired into `TenantConnection` |
| Resolvers | Domain, path and header strategies, `TENANCY_PRO_RESOLVER` names (D-011) | `src/resolver.rs` | done; `TenancyConfig` reads `TENANCY_PRO_RESOLVER` and the application passes it to `build` |
| Route groups | Tenant-only, central-only and universal groups (ISO-API-001) | `src/routes/` | done, unit and HTTP tests |
| Queue | Tenant stamp on jobs, tenant queue names, `TenantJob` worker middleware (ISO-QUEUE-001) | `src/queue.rs`, `src/queue/` | done, unit tests; needs an application `TenantJobRuntime` |
| Cache | `TenantCache` keys `tenant:<id>:g<generation>:<name>` over a `CacheBackend`; framework `Repository` adapter (ISO-CACHE-001, CACHE-REDIS-001) | `src/cache.rs`, `src/cache/` | done; the Redis test is `#[ignore]`d. No framework `tenant` cache store |
| Storage | `TenantDisk`, local root per tenant or one S3 bucket per tenant, traversal refused (ISO-STORAGE-001) | `src/storage/` | done, `tests/storage_isolation.rs` |
| Session | Boot checks (strict mode refuses the `cookie` driver) and `TenantSessionGuard` (ISO-SESSION-001) | `src/session/` | done, `tests/session_boot.rs` |
| Mail | `TenantMailSettings`, `TenantMailers`, sender and framework `Message` helpers (ISO-MAIL-001) | `src/mail.rs`, `src/mail/` | partial: decisions and helpers only. The framework has no per-tenant mailer, so no tenant transport is registered (blocked) |
| Broadcasting | `tenant.<id>.<name>` channel names and authorization (ISO-BROADCAST-001) | `src/broadcasting.rs` | done as pure functions; not registered with the framework |
| Logging | Tenant id in log lines and secret redaction (ISO-LOG-001) | `src/logging.rs` | done |
| Per-tenant site | Homepage and assets rendered from the tenant's own profile (SITE-001) | `src/site.rs`, `src/site/` | done, `tests/site_*.rs`; file-backed profile only |
| Backup and restore | `tenant:backup` and `tenant:restore` through `mysqldump` and `mysql` (BACKUP-001) | `src/ops/backup/`, `src/ops/restore/`, `src/commands/backup.rs` | done, fakes and refusal tests; live test `#[ignore]`d, last run 2026-12-24. Task BACKUP-001 waits for the owner's answer to Q-0009 |
| Example app | Boots a real application with the provider | `examples/basic/src/main.rs` | done (provider only, no `with_http`) |

## Framework APIs (laravel-rust 0.3.0, locked in `Cargo.lock`)
Paths are relative to `$CARGO_HOME/registry/src/index.crates.io-*/`. All were read in the source for this document.

| API | Used for | Source | Verified behaviour | Status in this crate |
|---|---|---|---|---|
| `laravel::foundation::ServiceProvider` | `TenancyServiceProvider` | `laravel-rust-0.3.0/src/foundation/provider.rs:66-113`; re-export `src/foundation/mod.rs:40` | Optional `config(&mut Config, &Env)`, `register(&mut Registrar)`, `boot(&self, app: &Container)` returning a future of `Result<()>`; a `boot` error stops the application. Added with `ApplicationBuilder::with_providers` (`src/foundation/mod.rs:506`). | used |
| `laravel::config::Section` (derive) | `TenancyConfig` | derive: `laravel-rust-macros-0.3.0/src/lib.rs:51-54` (attributes `env`, `section`); re-export `laravel-rust-core-0.3.0/src/config/mod.rs:46,147`, `laravel-rust-0.3.0/src/config.rs:47-48` | `Config::discover(crate, env)` reads every derived section of a crate (`config/mod.rs:373`); `Config::section::<T>()` panics if unset (`:405`). | used |
| `laravel::db::Migrations` | Per-tenant migration set | `laravel-rust-database-0.3.0/src/db/migrations.rs:66-90`; re-export `laravel-rust-0.3.0/src/db/mod.rs:51` | Private fields; only `Default` and `add`. Duplicate names fail at start. | used (`src/laravel.rs`) |
| `Registrar::migrations()` | Central (package) migrations | `laravel-rust-0.3.0/src/container/registrar.rs:440` (feature `database`) | Adds to the application-wide set that `migrate` runs. | used (`src/migrations.rs`); central only (D-005) |
| `Registrar::commands()` | Tenancy commands | `laravel-rust-0.3.0/src/container/registrar.rs:385` | | used (`src/commands.rs`) |
| `Registrar::middleware()` | Tenancy middleware | `laravel-rust-0.3.0/src/container/registrar.rs:334` | Returns `&mut MiddlewareConfig`; runs before the app's middleware callbacks. | used (`src/provider.rs`: `web` and `api` group `prepend`, session guard in `src/session/`) |
| `laravel::db::using_connection` | Per-request tenant connection (used by `src/middleware/layer.rs`) | `laravel-rust-database-0.3.0/src/db.rs:612` (free fn), `:359` (`DatabaseManager`); scope in `laravel-rust-core-0.3.0/src/db/defaults.rs:8-45`; re-export `laravel-rust-0.3.0/src/db/mod.rs:56` | Runs a future with `name` as default connection through a `tokio::task_local!`; the application default is unchanged. Panics outside an application context. | used (`src/middleware/layer.rs`) |
| `DatabaseManager::add_connection` / `remove_connection` / `disconnect` / `purge` | Register and close tenant connections | `laravel-rust-database-0.3.0/src/db.rs:291,458,428,435` | Runtime registration by name; pools open lazily. Config type `ConnectionConfig` (`laravel-rust-core-0.3.0/src/config/database.rs:191`, has `max_connections`, `acquire_timeout`, `idle_timeout`). | used (`src/middleware/layer.rs`: `add_connection` on registration, `remove_connection` on eviction; `disconnect` and `purge` unused) |
| `MiddlewareConfig::trust_hosts` | Central host trust (D-010) | `laravel-rust-http-0.3.0/src/http/middleware/pipeline.rs:1073`; `TrustHosts` in `.../middleware/hosts.rs:9-63` | Global middleware; rejects hosts not trusted with `400`. Default trusts `APP_URL` host and subdomains. Accepts `*.example.com` and `*` (any). Checks nothing in `local` and `testing`. | not used by the crate (only a test calls it); see B-2 |

Unverified: none of the APIs above. Not found as public API: a per-connection migration runner (B-1).

## Data flow
```mermaid
flowchart LR
  C[Client] -->|Host header| TH[TrustHosts global middleware]
  TH --> TM["Tenancy middleware"]
  TM --> D[Domain::parse]
  D -->|central host| CA[Central routes on central connection]
  D -->|other host| R["Tenant registry + cache (src/registry.rs)"]
  R -->|"miss: TenantLoader (application)"| CDB[(Central DB: tenants, domains, tenant_modules)]
  R -->|unknown or not active| X[404, no fallback in strict mode]
  R -->|active tenant| U["db::using_connection(tenant)"]
  U --> H[Handler, module check D-002]
  H --> TDB[(Tenant DB)]
```

## Main request
```mermaid
sequenceDiagram
  participant C as Client
  participant TH as TrustHosts
  participant M as Tenancy middleware
  participant R as Registry cache
  participant DB as Central DB
  participant H as Handler
  C->>TH: GET / (Host: shop.example.com)
  TH->>M: host trusted
  M->>M: Domain::parse(host)
  M->>R: lookup(domain)
  alt cache miss
    R->>DB: application loader: domains JOIN tenants WHERE domain = ?
    DB-->>R: tenant row or none
  end
  R-->>M: Tenant or unknown (negative-cached)
  alt unknown or status not active
    M-->>C: 404
  else active
    M->>H: using_connection("tenant:<id>", handler)
    H-->>C: response (tenant DB only)
  end
```

## External dependencies (`Cargo.toml`)
- `laravel-rust` 0.3.0, `default-features = false`, optional; feature `laravel` enables `laravel-rust/database-mysql` (a driver is required, finding F-001 in `plan/DECISIONS.md`).
- `idna` 1: UTS #46 host conversion.
- `moka` 0.12 (`future`): the tenant registry caches in `src/registry.rs` (`try_get_with` for single flight, `invalidate_entries_if` for per-tenant invalidation).
- MySQL server: central and tenant databases. The crate has no live MySQL test run yet.

## Trust boundaries
1. **Host header** (untrusted): parsed by `Domain::parse`, which never echoes raw input in errors. Only a parsed `Domain` reaches lookups.
2. **Central DB rows** (semi-trusted): tenant ids, database names and status are re-validated on load (`TenantId::new`, `DatabaseName::new`, `TenantStatus::from_str`), fixing PHP weakness 1.
3. **Tenant credentials**: held only as `Secret`; never logged or serialized. Provisioning (root) credentials are separate from tenant credentials (`tenant:create` reads the tenant password from `--password-file`; root credentials belong to the application's `TenantAdmin`).
4. **Tenant DB**: reached only inside a `using_connection` scope; no global default is changed, unlike PHP `DatabaseManager.php:67-71`.
5. **Operator config**: invalid tenancy config stops boot (`TenancyConfig::problems`).

## Blockers and open issues
- **B-1 No public migration runner.** `Migrator` (`laravel-rust-database-0.3.0/src/db/migrations.rs:176-248`) is public in `laravel-rust-database` but `laravel` imports it only crate-privately (`laravel-rust-0.3.0/src/db/mod.rs:40`, used in `src/db/commands.rs:503`). The framework `migrate` command runs the whole app-wide set on the chosen connection. Running a per-tenant set (D-001) needs either a direct `laravel-rust-database` dependency (internal crate, pinned `=0.3.0` by `laravel-rust`) or an upstream API. Decision needed.
- **B-2 `trust_hosts` vs dynamic tenant domains.** D-010 says the framework list keeps central hosts only. Verified behaviour (source read; no test of the crate exercises tenant custom domains through it): `TrustHosts` is global and returns 400 for any host not in the list, so tenant custom domains would be rejected before tenancy runs (outside `local`/`testing`). Options: `trust_hosts(["*"])` plus the tenant resolver as the only host check, or replace `TrustHosts` with a tenancy-aware check. D-010 needs revising.
- **B-3 Spawned tasks.** `using_connection` scope is a `tokio::task_local!`. A task started with `tokio::spawn` inside a handler does not inherit it by Tokio's rules; `src/middleware/mod.rs` cites the framework's `task::spawn` as inheriting the scope (`database.md:923`); a raw `tokio::spawn` does not. Spawned work and streamed bodies hold no lease (see D-013). Tenant work in background tasks must set the scope explicitly.
- **B-4 Env name compatibility.** PHP reads `TENANT_DB_PREFIX` (PHP config line 491); Rust has no prefix setting, `tenant:create` takes the database name. `TENANCY_PRO_CACHE_TTL` exists in both but defaults differ: PHP 3600 s (line 524), Rust 300 s (`src/config.rs:50`). See FEATURE_PARITY.md.
