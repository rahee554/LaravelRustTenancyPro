# ADR-0011: Package-owned central test console (opt-in, local only)

Status: **accepted** (owner answers below, 2026-12-21). Phase 1 (gate, guard, provider, one page) is built in `src/central_console/`; phases 2 to 6 are `(planned)`.

Written for: maintainers who move the central test console out of the test app (`LaravelRustTenancyTestApp`, git-ignored) into the crate, and reviewers who must check that the move does not ship an attack surface to production. Related: ADR-0001 (framework package model), ADR-0004 (isolation scope), D-012 (one concern per file, about 300 lines).

## Summary
The crate will own the console's routes, pages, assets and generic logic. An application gets it by turning on one cargo feature and adding one provider, with no app code. The console stays off unless four independent switches all allow it: the cargo feature, the provider, an explicit env flag, and a local or testing `APP_ENV`. When mounted, it answers only on loopback, on one configured host, and only to same-origin requests that carry a console header. The 14-tenant fixtures, the MySQL, PostgreSQL and Redis test servers and the test app's `.env` stay in the test app.

## Context
The owner wants the crate to work like a Laravel PHP package: whoever installs it gets its routes and UI without copying code. Today the console lives in the test app: 14 files in `src/central/`, 18 in `src/http/handlers/tenancy_test/`, 7 in `src/tenancy/`, 7 files in `resources/central-console/` and 1 in `resources/tenancy-test/`, plus `src/http/middleware/trace.rs`.

### Framework facts (laravel-rust 0.4.0, read from the registry source)
| Fact | Evidence |
|---|---|
| A package's entry point is `ServiceProvider`. `register` runs with the **final** config, before the app's callbacks. A route may be registered conditionally on config. | `laravel-rust-0.4.0/src/foundation/provider.rs:13-68` (example at 52-62), `:114-121` |
| `Registrar::routing()` lets a provider add routes and package assets. They register before the app's `with_routing`. | `laravel-rust-0.4.0/src/container/registrar.rs:386-390` |
| `Registrar::views()` lets a provider add view engines, namespaces and shared data. | `registrar.rs:398-402` |
| `Registrar::middleware()`, `commands()`, `migrations()` and `config()` (final) | `registrar.rs:392-396`, `:445-447`, `:486-502`, `:204-208` |
| `Registrar::instance()` registers shared state that handlers resolve. | `registrar.rs:515-517` |
| `discover(crate)` finds services, listeners, commands and schedules. It does **not** find routes or views. Routes need a provider. | `registrar.rs:711-745` |
| There is no package auto-discovery. The app adds providers with `with_providers`, and they run in order. | `laravel-rust-0.4.0/src/foundation/mod.rs:510-516` |
| `Routing::web` (web group), `api` (`/api` prefix, api group) and `routes` (no group) | `laravel-rust-http-0.4.0/src/routing/files.rs:25-42`, prefixing at `:84-116` |
| `Routing::assets(ns, embed!(..))` serves `/vendor/<ns>/<path>`. | `files.rs:44-63` |
| The asset service answers **before the route table**, on every host. Route middleware never runs for assets. | `laravel-rust-http-0.4.0/src/routing/assets.rs:19,73-80,153-157`; built at `laravel-rust-0.4.0/src/foundation/mod.rs:1244` |
| With `APP_DEBUG` on, embedded files are read from the build machine's source directory if it still exists. | `laravel-rust-core-0.4.0/src/embed.rs:9-15,68-82` |
| `embed!` resolves against the calling crate's `CARGO_MANIFEST_DIR`. | `laravel-rust-0.4.0/src/lib.rs:158-161`; `laravel-rust-macros-0.4.0/src/embed.rs:11-12` |
| `ViewConfig::namespace(ns, embed!(..))` exists, but `.html` views render only through MiniJinja. It is registered only with the `minijinja` feature, which is on by default and off in this crate. | `laravel-rust-http-0.4.0/src/view/config.rs:36-69`; `laravel-rust-0.4.0/src/foundation/providers.rs:76-87`; `laravel-rust-0.4.0/Cargo.toml:109-127`; this crate's `Cargo.toml:26` |
| `Html` is exported without MiniJinja. | `laravel-rust-0.4.0/src/view.rs:46-50` |
| `Router::domain`: domain routes beat host-less ones, and among domain routes the first registered wins. | `laravel-rust-http-0.4.0/src/routing/router.rs:320-342` |
| `Router::prefix`, `middleware`, `group` | `router.rs:316-318,345-347,385-387` |
| `APP_ENV` defaults to `production` and `APP_DEBUG` defaults to `false`. Parsing is case-sensitive, so `Production` becomes `Other`. | `laravel-rust-core-0.4.0/src/config/app.rs:21-27,98-111,139-150` |
| `Request::ip()` returns the peer address, or the proxy-reported address behind a trusted proxy. `host()` drops the port. | `laravel-rust-http-0.4.0/src/http/request.rs:544-546,640-647` |
| The tenancy provider prepends the tenant front to `web` and `api`. Host-less tenant routes on an unknown host return 404 before any handler runs. | this crate's `src/provider.rs:75-86` |
| `TENANCY_PRO_STRICT_MODE` defaults to `true`. | this crate's `src/config.rs:26-27` |

Online: the framework's package guide shows a provider calling `routing().web`, `views().namespace(.., embed!)`, `routing().assets` and `migrations().add`, and puts optional pieces behind cargo features (https://github.com/laravel/rust-framework/blob/0.x/docs/packages.md, branch 0.x, read 2026-12-21). Laravel PHP's closest precedent, Telescope, ships its own routes but serves its dashboard only in `local` unless a gate allows it. Its docs warn that a wrong `APP_ENV` makes it public, and they recommend manual, local-only registration (https://laravel.com/docs/12.x/telescope, 12.x, read 2026-12-21). Cargo features are unified across the dependency graph: any crate that turns a feature on turns it on for all (https://doc.rust-lang.org/cargo/reference/features.html, read 2026-12-21). **A feature alone is therefore not a security boundary.**

## Why the console is an attack surface
Mounted on a reachable host, the console and its tenant probes can do the following:
- **Impersonate.** Issue impersonation and handoff tokens, and redeem them on tenant hosts.
- **Seed.** Run module seeders on tenant databases and trim probe tables, which deletes rows.
- **Mail.** Send through a tenant's sender identity.
- **Write.** Write and delete files in tenant storage, and write tenant settings.
- **Read across tenants.** List every tenant, host, database name and pool stat, and proxy any tenant's rendered page back to the caller (`/central/api/render`).
- **Deny service.** Each `run/start` spawns up to 2000 operations at concurrency 64, and the number of concurrent jobs has no cap (`jobs.rs:27-45` bounds only stored results). That exhausts the pool budget for real tenants.
- **Accept forged requests.** Every action is a `GET` today, so any web page the developer opens can trigger it cross-site, and DNS rebinding can reach it through a hostname the attacker controls.

The console has no drop, delete, backup or restore action. Under this ADR it never gets one: lifecycle commands stay CLI-only.

## Decision
1. **Cargo feature `central-console`, default off**, implies `laravel`. Without it no console code, page or asset is compiled. Code lives in `src/central_console/` behind `#[cfg(feature = "central-console")]`.
2. **One explicit provider.** The app writes `providers.add(TenancyConsoleProvider::new(options))` after `TenancyServiceProvider`. Nothing is mounted by `TenancyServiceProvider` itself or by `discover`.
3. **Mount gate, decided in `register` from the final config** by a pure function `gate::decide(env_name, console_flag, strict_mode) -> Mount | Off | Refuse(reason)`, with no framework types so it is unit tested in the default build:
   - `TENANCY_PRO_CONSOLE` unset or `false` gives `Off`: no routes and no error.
   - Flag `true` with `APP_ENV` not exactly `local` or `testing` gives `Refuse`. That covers `production`, the default, `staging`, `Production` and any other name. This is an allowlist, not a denylist.
   - Flag `true` with `TENANCY_PRO_STRICT_MODE=true` gives `Refuse` (owner question Q1).
   - `Refuse` fails boot with the reason, the same way `TenancyConfig::problems` does. A console that was asked for but refused is a configuration error, not a silent skip (Q6).
4. **Request guard on every console and probe route** (`guard.rs`, route middleware). It answers the crate's canonical 404 (`not_found()`), never 403, so a refused request does not reveal that the console exists. It allows a request only when all of these hold:
   - the peer `request.ip()` is loopback;
   - `host()` equals the configured console host (default `127.0.0.1`), which defeats DNS rebinding (tenant probes use the tenant's own host instead);
   - `Sec-Fetch-Site` is absent or `same-origin`;
   - API calls carry `X-Tenancy-Console: 1`, which a cross-origin page cannot send without a CORS preflight that the console never answers.

   Actions that change state become `POST`.
5. **Routes.**
   - Central routes go through `routing().routes()` (no group, so the tenant front does not run) under `route.domain(host).prefix("/_tenancy-pro")`. The vendor-style prefix avoids clashing with app routes, because provider routes register first and first-registered wins.
   - Tenant probes go through `routing().api()` under `/_tenancy-pro/probe`, so they run inside the tenant scope.
6. **Assets are not served through `routing().assets()` or `views().namespace()`.** The asset service runs ahead of the guard on every host. Namespaced views would force MiniJinja onto every app through feature unification. Instead, files are compiled in with `include_str!(concat!(env!("CARGO_MANIFEST_DIR"), ..))` and served by handlers inside the guarded group, the test app's `page.rs` pattern. They live in `resources/central-console/` and `resources/tenant-console/`, inside the published package (not in `Cargo.toml` `exclude`).
7. **State in the container, not statics.** `ConsoleState` holds the live view, flow ring, jobs and canary tokens. It is registered with `Registrar::instance` and read through `Inject<ConsoleState>`, so two applications in one test process never share state. Every buffer is bounded, and there are at most N concurrent run jobs (default 4).
8. **App-specific data comes through traits, with a safe default.**
   - `ConsoleDirectory` (required) lists tenants: id, host, engine label, status and database.
   - `ConsoleFixtures` (optional) supplies the isolation canary tables, the demo seeder and ledger, the settings backend, the impersonation token store, render rows and the homepage source.
   - A feature without its fixture reports `skipped` ("NOT TESTED"), which the runner already supports (`central/ops.rs:27-42`).
9. **Mail probes use only an in-memory sink.** The console never sends through a real transport.
10. **Zero cost when off.** When the feature is not compiled or the gate says `Off`, no route, middleware, trace hook or state exists. When mounted, the trace marks add two `Instant::now()` calls and one bounded ring push per tenant request (unmeasured).

## File map (test app to crate)
| Test app | Crate (planned) | Notes |
|---|---|---|
| `src/central/mod.rs` | `central_console/routes.rs` | Prefix and host from options. `scale_results` (reads the app's `storage/` file) stays app-side or is dropped. |
| `central/page.rs` + `resources/central-console/*` | `central_console/assets.rs` + `resources/central-console/*` | JS URLs change to `/_tenancy-pro/...`, and actions use POST plus the header. |
| `central/client.rs`, `stats.rs`, `live.rs`, `flow.rs`, `jobs.rs`, `run.rs`, `ops.rs` | `central_console/central/*` | Statics become `ConsoleState`. Concurrent jobs are capped. |
| `central/tenants.rs` | `central_console/directory.rs` (trait) | The SQL over the app's sqlite registry stays app-side, as the trait impl. |
| `central/pool.rs`, `registry.rs`, `resolvers.rs` | `central_console/central/*` | Take the `PoolBudget`, `TenantRegistry`, backend and loader from options, not `SqliteRegistry`. |
| `central/render.rs`, `central/impersonation.rs` | `central_console/central/*` | Through `ConsoleFixtures`, skipped by default. |
| `http/middleware/trace.rs` | `central_console/trace.rs` | `trace_start` is prepended and `trace_scoped` appended by the provider. The resolve/connect split needs the app to pass `trace_resolved` in `with_http` (optional). |
| `http/handlers/tenancy_test/mod.rs`, `identity.rs`, `stress.rs`, `page.rs` + `resources/tenancy-test/index.html` | `central_console/probes/*` + `resources/tenant-console/index.html` | Engine comes from the directory row, not from the `engine_of` id prefix. |
| `features/cache.rs`, `storage.rs`, `mail.rs`, `queue.rs`, `signed.rs`, `session.rs` | `central_console/probes/*` | Generic. The mail sink is in-memory. The tenant list for mailers comes from the directory. |
| `features/seed.rs`, `settings.rs`, `impersonate.rs`, `render.rs`, `homepage.rs`, `isolation.rs` | `central_console/probes/*` | Through `ConsoleFixtures`. |
| `src/tenancy/*` (seed, mysql, pgsql, store, probe_tables, provider, `Handles`), `whoami.rs`, `.env`, the 14 tenants, the MySQL, PostgreSQL and Redis servers | **stays in the test app** | It implements `ConsoleDirectory` and `ConsoleFixtures` and adds the provider. |

Every crate file stays under 300 lines. The largest sources today are `run.rs` (201 lines), `isolation.rs` (200) and `console.js` (262).

## Phases (each green on `cargo fmt --check`, `cargo clippy --all-targets --features mysql,central-console -D warnings`, `cargo test`, `cargo test --features mysql`, plus `cargo test --features mysql,central-console --lib central_console`)
1. **Gate and skeleton.** The feature, the config fields (`TENANCY_PRO_CONSOLE`, `TENANCY_PRO_CONSOLE_HOST`), `gate.rs`, `guard.rs`, `provider.rs` and one page.
   - Unit tests cover every `decide` row.
   - App tests (`Application::configure().replace_env(..)`) cover: Off gives no route; production plus flag fails boot; loopback with the right host gives 200; wrong host, cross-site or a missing header gives 404.
   - `cargo package --list` contains `resources/central-console/`.
2. **Central console, generic.** Assets, `ConsoleState`, client, stats, live, flow, jobs with a concurrency cap, run and ops, `ConsoleDirectory`, and the pool, registry and resolver features. Tests: ring and job bounds, cap refusal, and a fake directory.
3. **Tenant probes, generic.** Identity, stress, cache, storage, mail (sink), queue, signed and session under the api group with the guard. Tests: a probe on a non-loopback peer gives 404, and each probe passes on a fixture tenant.
4. **Fixture features.** The `ConsoleFixtures` hooks for isolation, seed, settings, render, homepage and impersonation. Tests: the default gives `skipped`, and a fake fixture gives a pass. Impersonation waits for Q3.
5. **Test app switch-over.** Delete the moved files, implement the two traits, add the provider and set the env. The run matrix gives the same pass, fail and skip results as before the move.
6. **Docs.** `GUIDE` console section, `ARCHITECTURE`, `STRUCTURE`, `LOGIC`, `SECURITY-REVIEW` entry and `CHANGELOG`.

## Alternatives rejected
- **Keep the console in the test app.** The owner wants it in the package.
- **A separate companion crate** (`laravel-rust-tenancy-pro-console`). It isolates most strongly, but means a second crate to version and publish. Revisit if the feature grows (Q5).
- **`routing().assets()` and namespaced views.** They bypass the guard, or force MiniJinja on apps (facts above).
- **The cargo feature as the only switch.** Feature unification means it is not a boundary.
- **A Telescope-style app gate as the only check.** Packages cannot register auth guards (framework package guide), and the crate has no user model. It may come later as an optional extra hook (Q4).
- **403 on refusal.** It reveals that the console exists. 404 matches the crate's fail-closed answer.

## Consequences
- Apps that never enable the feature see no change in code, binary or routes.
- The test app needs `TENANCY_PRO_CONSOLE=true`, `APP_ENV=local` and, if Q1 holds, `TENANCY_PRO_STRICT_MODE=false`.
- Two public traits and one provider join the API under the feature, with semver duties.
- The console's JS changes URLs and methods. Test app scripts that call `/central/api/*` (for example `scripts/tenancy-scale.mjs`) must follow.

## Owner questions
- **Q1.** Should strict mode (on by default) refuse the console? Recommended: yes, as the brief asks. The cost is that the test app runs with `TENANCY_PRO_STRICT_MODE=false`, which turns session misconfiguration into warnings. The fail-closed sentinel does not depend on strict mode (`src/provider.rs:114-116`).
- **Q2.** Should the env allowlist be exactly `local` and `testing`, with `staging` refused? Recommended: yes.
- **Q3.** Should the crate's console ship impersonation (through an app token store), or should impersonation stay app-side? Recommended: ship it behind `ConsoleFixtures`, skipped by default.
- **Q4.** Should there be a later optional `authorize(&Request) -> bool` hook for shared dev servers? Recommended: defer.
- **Q5.** Is a cargo feature in this crate acceptable, rather than a companion crate? Recommended: yes.
- **Q6.** Should the flag in a disallowed env fail boot, rather than skipping quietly? Recommended: fail boot.
- **Q7.** Are the names acceptable: feature `central-console`, module `central_console`, URL prefix `/_tenancy-pro`, env `TENANCY_PRO_CONSOLE` and `TENANCY_PRO_CONSOLE_HOST`?

### Owner answers (2026-12-21; the recommended options)
Q1 yes, strict mode refuses the console. Q2 yes, exactly `local` or `testing`. Q3 impersonation comes later as an extra, not in phase 1. Q4 defer the authorize hook. Q5 a cargo feature in this crate. Q6 the flag in a disallowed env fails boot. Q7 the names as listed.

### Phase 1 as built
- `gate::decide(Option<&str>, flag, strict)` with a unit test per row; the provider passes `config.app.env.as_str()` and folds a malformed `TENANCY_PRO_CONSOLE_HOST` into `Refuse`.
- Routes are host-less under `routing().routes()` with `prefix("/_tenancy-pro")`, not `domain(host)`: a wrong host must get the crate's canonical 404, and a non-matching domain route would give the framework's 404 instead. The guard's host check is the DNS-rebinding defence (`TrustHosts` is off in `local` and `testing`).
- Two guard kinds. The page (`GET /_tenancy-pro`) needs loopback, the console host, `Sec-Fetch-Site` absent, `none` or `same-origin`, and a safe method, but no header, because a typed URL cannot carry one. The API (`GET /_tenancy-pro/api/ping`) also needs `X-Tenancy-Console: 1`. Any `Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host` or `X-Real-IP` header that reaches the guard refuses. The framework strips `Forwarded` and `X-Forwarded-*` from an untrusted peer before routing (`laravel-rust-http-0.4.0/src/http/middleware/proxies.rs:95-106`), so in practice `X-Real-IP` is the one that catches a local reverse proxy. **Residual risk:** an untrusted local reverse proxy that sets none of these makes remote clients look like loopback; the `APP_ENV` allowlist and strict-mode refusal are the boundary there.
- The page is `resources/central-console/index.html`, compiled in with `include_str!`.
