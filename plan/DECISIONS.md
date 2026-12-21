# Decisions

Status note (2026-12-20): D-001 to D-013 are implemented as described, except where a line says otherwise. Per-decision implementation status is in `docs/ROADMAP.md`.

Written for: engineers building and reviewing laravel-rust-tenancy-pro.

## D-001 Use the framework's package migrations, one set per tenant
Context: the Laravel Rust migrator (`laravel-rust-database` 0.3.0, `src/db/migrations.rs`) runs every registered migration
that is not yet recorded in the target database's `migrations` table. `Migrations` has private fields and only `add`,
so a set cannot be filtered after it is built.
Decision: each ERP module owns a `migrations!` set. For a tenant, build a new `Migrations` by `add`-ing the sets of its
enabled modules (dependency-resolved, core always included) and run the migrator on that tenant's connection.
Consequence: a disabled module's migrations never run on that tenant. Their tables are not created.

## D-002 Modules are the unit of migration, routes and visibility
A module = migrations + routes + permissions + menu entries. Core is always enabled.
Visibility is enforced in middleware: a route tagged with a module the tenant does not have returns 404 (not 403),
so the existence of the module is not revealed.

## D-003 Enabled modules live in the central database
Table `tenant_modules(tenant_id, module_key, enabled_at, enabled_by)`. Enabling a module enables its dependency closure.
Disabling a module is allowed only when no enabled module depends on it.
Disabling never drops data. The framework is forward-only, so disabling hides the module and leaves its tables in place.

## D-004 Module catalog is validated at startup
Keys are `[a-z0-9][a-z0-9_-]{0,63}`. Unknown dependencies, duplicate keys and dependency cycles are rejected.
- Upstream finding: laravel-rust 0.3.0 with only the `database` feature (no driver) fails to compile (E0004 on DriverConn in laravel-rust internals). Crate therefore requires a driver; `laravel` enables database-mysql for now.

## D-005 Central and tenant migrations are separate registries
Central migrations (tenants, domains, tenant_modules, provisioning state, seed ledger) run only on the central connection.
Tenant migrations run only on a tenant connection, built per tenant from its enabled modules (D-001).
A tenant connection can never receive a central migration, and the central connection never receives a tenant migration.
Both registries are separate types, so the compiler prevents mixing them.

## D-006 Central and tenant seeders are separate and explicit
Seeders are never run by `migrate`. They run only through an explicit command (`db:seed` equivalents) or the first-enable hook below.
Seeders are registered per module and run only for modules the tenant has enabled.
Seeders must be idempotent (`first_or_create`, `upsert`), as the framework requires, because they can be run again.

## D-007 Run only when needed
- Request handling never runs migrations or seeders. A request for a tenant whose schema is behind returns 503 and does not write.
- A migration target is "pending" when its expected migration names are not all recorded on its database. Only pending work runs. An up-to-date target is a no-op.
- A module's seeders run once, when the module is first enabled for a tenant. The result is recorded in the central seed ledger, so a second enable does not reseed.
- `tenant:migrate --domain=<host>` resolves the host with the same normalization as request handling and migrates only that tenant.
- `tenancy:check --domain=<host>` reports pending central and tenant migrations and seeders without writing anything.

## D-008 Command parity with the PHP package
Every PHP command is mapped in `docs/COMMANDS_PARITY.md`, with its Rust name and status. Commands that are not implemented yet are marked planned, not done.

## D-009 Follow the framework's package model
The crate is a Laravel Rust package, as `docs/packages.md` describes:
- `laravel-rust` with `default-features = false` (default features would pull Inertia and MiniJinja into every app).
- A `TenancyServiceProvider` implementing `ServiceProvider` (`config`, `register`, `boot`). The application adds it with `with_providers`.
- Settings are a `#[derive(Section)]` struct (`src/config.rs`) read with `config.discover`. Values are read with `laravel::config().section::<TenancyConfig>()`. Durations use `ExactDuration`.
- The configuration is validated at boot, and an invalid configuration stops the application from starting. Verified by `tests/provider_boot.rs` against a real `laravel::Application`.
- Package migrations and commands are registered through `Registrar::migrations()` and `Registrar::commands()`, not by hand (`src/provider.rs`).

## D-010 Host trust: framework list plus tenant resolver
The framework's `trust_hosts` is a static list set in `src/app.rs`. Tenant domains are dynamic, so the list cannot hold them.
Decision: the framework list keeps the central hosts. Tenant hosts are checked by the tenant resolver (normalized, exact match, active status), and that check fails closed.
Absolute URLs for a tenant are built from the tenant's own domain, never from a shared default.
Central routes (ARCH-002-F2): routes registered with `Routing::routes` never run the tenancy middleware, and a route without a domain answers on every trusted host (http `src/routing/files.rs:38-42`, `src/routing/router.rs:326-327`). Central routes are host-restricted, and routes that touch central data need a central host that tenants never use. Under `path`, a tenant id must not equal a central route's first path segment (ADR-0004 G17). The full rule and its evidence are in ADR-0004 section 9, "Central routes".

## Finding F-001 Upstream: laravel-rust `database` feature needs a driver
See D-001 notes. `laravel-rust` 0.3.0 fails to compile with `database` alone (E0004 on `DriverConn`). Packages must enable one driver.

## D-011 Tenant identification is a runtime strategy, not one fixed rule
Applications differ: some identify tenants by domain, some by path prefix, some by a header from a trusted proxy, some by the authenticated user.
Decision: `TenantResolver` is a trait (`src/resolver.rs`). The strategy is named by `TENANCY_PRO_RESOLVER` (`domain`, `path`, `header`; parsed by `ResolverKind`, not read by `TenancyConfig`) and built by the application at startup as `Box<dyn TenantResolver>`, so one binary can serve different app shapes. Each strategy fails closed on malformed input.
The authenticated-user strategy needs the app's auth guard and is added with the auth integration, not in the core.

## D-012 One concern per file
Files are split by concern. `src/domain/` is split into `error`, `value`, `normalize`, `central` and `tests`. Target: no source file over about 300 lines. A file that grows past that is split before more code is added.

## D-013 Tenant pools: full-allowance accounting, leases, LRU among idle pools
Each process keeps one connection pool per tenant, bounded by `TENANCY_PRO_POOL_MAX_CONNECTIONS` (per pool), `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` (total) and `TENANCY_PRO_MAX_ACTIVE_POOLS` (count).
Decision: capacity is `min(max active pools, total / per-pool)`. A registered pool is counted at its full per-pool allowance even when idle, so the budget is a conservative bound on registered pools. A pool with an active lease is never evicted. When every pool is leased, a new tenant is refused with 503. Eviction removes the least recently used idle pool. `evict` drops an idle pool explicitly; it returns `false` when the pool is leased or not open, and the caller must retry while leased.
`acquire` compares the tenant's database settings (host, database, user, password) with those the pool was registered with. If they differ and the pool is idle, the old pool is unregistered and the new settings are registered again under the budget lock. If they differ and the pool is leased, `acquire` returns `PoolError::SettingsChanged`, which the middleware answers with 503 until the leases are released; the old pool stays meanwhile. Settings that cannot be turned into a connection (a malformed host or port) are refused with 500 before any pool is registered.
Consequence: an evicted pool that still has checked-out connections can keep them open until they are returned, so the physical total can briefly exceed the budget. A lease covers only the handler future. Work spawned with `tokio::spawn`, or a response body read after the handler returns, holds no lease, so its pool can be evicted or replaced under it (see B-3 in `docs/ARCHITECTURE.md`).
Why: a running request must never lose its pool, and the process must stay within its connection limits.
Status: implemented in `src/pool/` and `src/middleware/` (`TenantConnection`, feature `laravel`).

## ARCH-002 decision record
Decisions 1-7 were recorded with `axonloop.py project decision "<text>" --task ARCH-002 --by agent --topic isolation-scope`:
1. Tenant context is one hidden context marker (`tenancy_pro.tenant_id`) plus a logged `tenant` tag; every tenant resource adapter fails closed when the marker is missing, and `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` never relaxes this.
2. Queue: one central queue on an explicitly named central connection; tenant jobs declare a `TenantJob` middleware that re-enters the tenant scope from the hidden marker and fails the job when the marker or tenant is missing; tenant jobs carry keys not models and guard `failed`.
3. API and web routes: tenancy middleware is prepended to the `api` and `web` groups; no tenant means 404; routes outside both groups are central-only.
4. Cache and sessions: `database` store and driver with no fixed connection, so data lives in the tenant DB; a Redis cache only through a `tenant`-prefixed store; strict mode refuses shared stores and `SESSION_DOMAIN`; a session guard binds each session to its tenant.
5. Storage: per-tenant disks built at run time (local root per tenant, or one S3 bucket per tenant); tenant code never uses the default disk.
6. Mail: a custom `tenant` default mailer whose transport selects tenant sending settings and refuses sends without the marker; central mail names the `central` mailer.
7. Logs are tagged per tenant, not split; broadcasting uses `tenant.<id>.*` private or presence channels authorized against the current tenant; Reverb, log sinks, queue storage and the app key are central-only.

Decisions 8-15 refine 1-7 after review and are recorded the same way (`--task ARCH-002 --topic isolation-scope`). Their texts are in the AxonLoop decision log, read through `axonloop.py answer`. If a recorded text and ADR-0004 disagree, the recorded text wins until a superseding decision is recorded.

Not yet in the AxonLoop decision log:
- From ARCH-002-F2:
  - central routes are host-restricted (ADR-0004 section 9, "Central routes"; recorded in D-010 above);
  - tenant cache tables are pruned by a per-tenant job (ADR-0004 Consequences, G18);
  - the operator owns the `tenant` and `central` mailer entries, and the provider owns the `tenant` driver (ADR-0004 section 2).
- From the ARCH-002 fix pass:
  - strict mode refuses the `cookie` session driver; only `database` with no fixed connection passes (ADR-0004 sections 5 and 9, check 3);
  - central administration and central sign-in require the `domain` resolver or a separate central host, and the resolver step gives no tenant on a central host under every strategy (ADR-0004 section 9, "Central routes");
  - accepted risk: tenant credentials are stored readable in the central DB, and the operator restricts access to it (ADR-0004 section 7);
  - accepted risk: anyone who can write the central queue tables can run a job as any tenant, and the operator restricts write access (ADR-0004 section 3).
