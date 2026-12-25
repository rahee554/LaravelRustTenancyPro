# Best practices

Practices for running laravel-rust-tenancy-pro, each tied to code in this crate or to the laravel-rust 0.5.0 source.
References are `file:line` and were read for this document. Framework paths are relative to
`laravel-rust-*-0.5.0` in the Cargo registry.

## 1. Size tenant pools from the connection budget

- Three limits apply: connections per tenant pool (`TENANCY_PRO_POOL_MAX_CONNECTIONS`, default 3),
  connections across all tenant pools (`TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS`, default 300) and tenant pools
  open at once (`TENANCY_PRO_MAX_ACTIVE_POOLS`, default 100). `src/config.rs:28-38`.
- Capacity is `min(max_active_pools, max_total_connections / max_connections)`. `src/pool/limits.rs:90-93`.
  With the defaults that is `min(100, 300 / 3)` = 100 pools.
- Keep the total at or below what the MySQL server allows (`max_connections` on the server, minus central and
  admin connections). The crate cannot see the server limit, so this check is yours.
- A registered pool counts at its full allowance even when idle, so the budget is a conservative bound.
  A leased pool is never evicted; when every pool is leased a new tenant gets 503. The least recently used
  idle pool is evicted first. D-013 in `plan/DECISIONS.md`.
- The physical total can briefly pass the budget after an eviction, because an evicted pool keeps its
  checked-out connections until they return. Leave headroom on the server. D-013, "Consequence".
- A lease covers only the handler future. For a task or a response body that goes on after the handler
  returns, use `tenancy::spawn` and `tenancy::stream` (`src/tenancy/`): they keep the lease. A slow
  client then keeps a pool, so wrap only bodies that read the database. D-013, "Consequence".
- Boot refuses bad values: zero per pool, total below one pool, zero active pools. `src/config.rs:70-83`.
  `PoolLimits::new` applies the same checks when limits are built by hand (`src/pool/limits.rs:42-52`).
- Set `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` (default 10 s) and `TENANCY_PRO_POOL_IDLE_TIMEOUT` (default 300 s)
  to match your traffic. `src/config.rs:42,46`.

## 2. Keep tenant identification fail-closed

- A request with no tenant context gets `RoutingError::MissingTenant`, which the middleware answers with 404.
  `route` takes the context as an `Option` and has no central-connection branch, so there is nothing to fall
  back to. `src/middleware/routing.rs:58`, status mapping at `:43`.
- A tenant whose status is not servable is refused with 404 as well. `src/middleware/routing.rs:59-61`.
- `TENANCY_PRO_STRICT_MODE` defaults to true. `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` defaults to false, and
  boot validation refuses `ALLOW_CENTRAL_FALLBACK=true` while strict mode is on. `src/config.rs:17-22`,
  `:65-69`. Leave both at their defaults in production.
- `allow_central_fallback` is read by the boot check (`src/config.rs:89`) and by `fails_closed`
  (`src/database/fail_closed.rs:35-37`): outside a tenant scope the default connection is refused unless it
  is true. Keep it false.
- Tenant resolution is a runtime strategy chosen at startup (D-011 in `plan/DECISIONS.md`; `ResolverKind`
  in `src/resolver.rs`). Use the header strategy only behind a proxy that strips the header from client
  requests.
- Unknown hosts are remembered for `TENANCY_PRO_NEGATIVE_CACHE_TTL` (default 60 s) so they do not hit the
  database on every request. `src/config.rs:53-54`.

## 3. Wrap credentials in `Secret`

- Hold every tenant database password in `Secret`. `Debug` prints `Secret("[redacted]")` and `Display` prints
  `[redacted]`. `src/secret.rs:22-31`.
- `Secret` derives neither `Serialize` nor a manual impl. The test
  `secret_does_not_implement_serialize` in `src/secret.rs` (feature `central-console`) does not
  compile if `Secret` implements `Serialize`. A second test keeps `serde` an optional dependency.
- Call `expose()` only where the value goes to the driver, never to format it. `src/secret.rs:17`.
- Error messages carry no tenant data: `RoutingError` prints fixed strings. `src/middleware/routing.rs:26-31`.

## 4. Keep central and tenant migrations separate

- Central migrations (tenants, domains) run only on the central connection. Tenant migrations run only on a
  tenant connection, built from that tenant's enabled modules. D-005 in `plan/DECISIONS.md`.
- Seeders are separate and explicit, in their own registry. D-006.
- Requests and routine runs only apply pending work. D-007.
- The central set is registered by `register` in `src/migrations.rs:11-13`, from the framework's
  `laravel::db::migrations!` macro (`src/migrations.rs:8`). Add central migrations to that set, not to a
  tenant module.
- Tenant migrations come from `ModuleMigrations`, exported behind the `laravel` feature. `src/lib.rs:19-21`.
- Disabling a module hides it and leaves its tables. D-003 and the consequence note in `plan/DECISIONS.md`.

## 5. Respect the `laravel` feature boundary

- The core (domain, modules, tenant, secret, resolver, registry, pool, plan, ops) builds without the framework.
  The crate forbids unsafe code at `src/lib.rs:6`.
- Framework code sits behind `#[cfg(feature = "laravel")]`: the `laravel` module and `ModuleMigrations`
  (`src/lib.rs:18-21`), `commands` (`:36-37`), `config`, `migrations`, `provider` and `TenancyServiceProvider`
  (`:40-47`).
- `laravel` enables `laravel-rust` with `database-mysql`, and `mysql` implies `laravel`. `Cargo.toml:27-33` (a `redis` feature also exists, for the tests).
- Put new framework code behind the gate and keep it out of the core. Verify both builds:
  `cargo test` and `cargo test --features mysql`.
- `PoolLimits::from_config` shows the pattern: the core type stays free of the framework and a gated
  constructor reads the config. `src/pool/limits.rs:66-69`.

## 6. Ship package routes and pages safely (Admin Console, ADR-0013; test page, ADR-0011)

Applies to laravel-rust 0.5.0 and Cargo (stable). Citations were checked against the 0.5.0 source. Sources: framework package guide
https://github.com/laravel/rust-framework/blob/0.x/docs/packages.md (0.x, read 2026-12-21); Cargo features
https://doc.rust-lang.org/cargo/reference/features.html (read 2026-12-21); Laravel Telescope authorization
https://laravel.com/docs/12.x/telescope (12.x, read 2026-12-21).

- **Must:** register package routes from the provider's `register` with `Registrar::routing()`
  (`laravel-rust-0.5.0/src/container/registrar.rs:400`, `Registrar::routing`). The config is final there, so a route can be
  conditional (`src/foundation/provider.rs:52-62,114-121`).
- **Must:** treat a cargo feature as a build switch, not a security boundary. Features are unified across the
  graph, so a debug or test surface also needs a runtime gate (an explicit env flag plus an `APP_ENV` allowlist).
- **Must:** allowlist environments (`local`, `testing`). `APP_ENV` defaults to `production` and is
  case-sensitive (`laravel-rust-core-0.5.0/src/config/app.rs:21-23,135-150`).
- **Avoid:** `Routing::assets` for anything that must be guarded. The asset service answers before the route
  table on every host (`laravel-rust-http-0.5.0/src/routing/assets.rs:153-157`). Serve such files from
  handlers inside the guarded route group.
- **Avoid:** namespaced `.html` views in this crate. They need the `minijinja` feature, which the crate leaves
  off (the crate's `Cargo.toml` does not enable it), and enabling it would force MiniJinja on every app.

## Framework APIs this crate uses (verified in 0.5.0)

| API | Source |
|---|---|
| `#[derive(Section)]` with `#[env(...)]`, `seconds` unit | `laravel-rust-macros-0.5.0/src/lib.rs:51`, `src/section.rs:328,435` (`seconds` unit) |
| `laravel::config::Section` re-export | `laravel-rust-core-0.5.0/src/config/mod.rs:46,147` |
| `ExactDuration` | `laravel-rust-core-0.5.0/src/time/exact.rs:49` |
| `laravel::db::migrations!` | `laravel-rust-database-macros-0.5.0/src/lib.rs:58` |
| `Registrar::migrations()` | `laravel-rust-0.5.0/src/container/registrar.rs:520` |
| `db::Migrations::add` | `laravel-rust-database-0.5.0/src/db/migrations.rs:100` |
