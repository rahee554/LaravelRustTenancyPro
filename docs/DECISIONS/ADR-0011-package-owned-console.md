# ADR-0011: Package-owned central test console (opt-in, local only)

Status: **accepted; build in progress** (owner answers below, 2026-12-21). The code so far is in `src/central_console/`, with `resources/central-console/` and `resources/tenant-console/`. The owner's decisions of 2026-12-25 at the end change two points of the original text: the demo tenants are the crate's too, and the page has tenant operations. Where the sections below differ from them, the later section counts.

Written for: maintainers who move the central test console out of the test app (`LaravelRustTenancyTestApp`, git-ignored) into the crate, and reviewers who must check that the move does not ship an attack surface to production. Related: ADR-0001 (framework package model), ADR-0004 (isolation scope), D-012 (one concern per file, about 300 lines).

## Summary
The crate will own the console's routes, pages, assets and generic logic. An application gets it by turning on one cargo feature and adding one provider, with no app code. The console stays off unless four independent switches all allow it: the cargo feature, the provider, an explicit env flag, and a local or testing `APP_ENV`. When mounted, it answers only on loopback, on one configured host, and only to same-origin requests that carry a console header. (Until 2026-12-25 the demo tenants stayed in the test app; see the end.)

## Context
The owner wants the crate to work like a Laravel PHP package: whoever installs it gets its routes and UI without copying code. Today the console lives in the test app: 14 files in `src/central/`, 18 in `src/http/handlers/tenancy_test/`, 7 in `src/tenancy/`, 7 files in `resources/central-console/` and 1 in `resources/tenancy-test/`, plus `src/http/middleware/trace.rs`.

**Update 2026-12-24.** The test app's pages were redesigned. `resources/central-console/` now has 10 files (`panels.js` is gone; `tests.js`, `board.js`, `inspector.js`, `ramp.js` and `matrix.js` are new), and `resources/tenancy-ui/base.css` holds the colours and type that both pages share. `src/central/page.rs` serves them from one table. The app has browser tests in `tests/browser/` (`npm run test:browser`). Phase 2 starts from these files; the largest script is still under 300 lines.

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

The console has no action that drops a tenant. Backup, restore, maintenance, status and scheduled deletion were added on 2026-12-25 under narrow rules; see the end.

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

## Owner decisions of 2026-12-25
The owner asked for a test application that is again a normal, freshly created Laravel Rust application, with everything about tenancy made and registered by the crate; and for backup, restore, maintenance and the other tenant operations on the page.

### 1. The demo is the crate's
`TenancyConsoleProvider::demo()` replaces the row "**stays in the test app**" of the file map. It needs the same four switches as the console and makes nothing when any of them is off. It cannot be used beside an application's own `TenancyServiceProvider`: boot fails with the reason.

| It makes | Where | How it is recognised as the demo's |
|---|---|---|
| its registry (tenants, domains, maintenance, deletions, a queue, a cache table) | `storage/framework/tenancy-pro-demo/central.sqlite`, connection `tenancy-pro-demo`; never the application's database | its own file |
| ten SQLite tenants (`TENANCY_TEST_TENANTS`) | the crate's default folders, `storage/tenants/tenantN/` | a file `.tenancy-pro-demo` with the tenant's id |
| two MySQL or MariaDB tenants, when `TP_MYSQL_ROOT_PASSWORD` is set | databases and logins `tenancy_pro_demo_*` | a table `tenancy_pro_demo_owner` with the tenant's id |
| two PostgreSQL tenants, when `TP_PG_ADMIN_PASSWORD` is set | databases and roles `tenancy_pro_demo_*` | a comment on the database and the role |

The mark decides, not the name. A folder, database or login with the right name and no mark belongs to someone else: it is left alone, its tenant is left out, and the page says why. Every name the demo uses comes from a fixed list (`demo/roster.rs`), never from a request.

An application keeps one dependency line and one provider line. No lines at all is not possible: the framework has no package auto-discovery (facts above).

### 2. Tenant operations, and one narrow change to "no destructive actions"
The view "Operations" and two squares ("Maintenance", "Backup and restore") call the same functions as the commands (`src/ops`, `src/backups.rs`).

| Operation | The application's own tenants | Tenants the demo made |
|---|---|---|
| Look | yes | yes |
| Maintenance, back up, activate, suspend, migrate, cancel a deletion | only with `ConsoleOptions::with_tenant_operations()` (off by default) | yes |
| **Restore, schedule a deletion** | **never: the page shows the command** | yes, with the tenant's id typed |
| Delete now | never: `tenant:purge-due --execute` | never: the same command |

- "Made by the demo" is read on the server for every request from the marks above, never from the id or from what the page sends.
- Every action is a `POST` behind the guard, runs as one of the console's bounded background jobs, and only one runs per tenant at a time.
- Answers name files, never folders, and never a credential.
- An active demo tenant is restored live, so the restore always writes a backup of the current data first. Stored routines in a backup are never accepted from the page.

### 3. What the load runs may do
A run inside a request stops starting work after 20 seconds, because the framework ends a request after 30, and reports what it really did. Stopping early is not a failure; an error, an answer of another tenant or no finished operation is. The page's limits are 50,000 requests with 256 at once, and a test table of 200,000 rows (1,000 for an application's own tenants). That table (`tenancy_pro_console_rows`) is removed after the run unless the person asks to keep it.

### As built, where it differs from the plan
- Traits: `ConsoleDirectory` has a ready implementation over the crate's central tables (`CentralDirectory`, the default). `ConsoleFixtures` is off by default; `with_probe_tables()` turns the crate's own on. It creates tables that start with `tenancy_pro_console_` in tenant databases and nothing else.
- Impersonation (Q3) is in: its token store is in memory.
- The trace marks are added by the provider through `TenancyServiceProvider`'s own steps, only when the console mounts, so the application passes nothing.
- The tenant pages and probes answer on the tenants' hosts, behind the same guard with "already resolved to a tenant" in the place of the host check.
- The worker test starts a second process of the same application (`queue:work`) and reads what its jobs wrote into a temporary folder.
- Pages load only their own files. The content security policy allows no inline script.
- `scripts/tenancy-*.mjs` and the saved "many tenants" table of the test app were dropped: the load view does the same live.

## Part of the Admin Console (owner decision of 2026-12-25)

The owner decided: the test page is a section of the Admin Console (ADR-0013), nobody but a signed-in admin may run a test, and the addresses are `/tenancy-pro/<name>`. Where the sections above differ, this one counts.

**One table, one gate.** The page is `/tenancy-pro/tests`; its files, reads and starts are below it. They are entries of the Admin Console's route table (`src/admin_console/test_page/routes.rs`), so they pass every check of ADR-0013: host, network, session, role `owner`, and for every `POST` the CSRF token and the exact `Origin`. Reads and changes are different types (`src/central_console/call.rs`), so a `GET` entry cannot name a start. Without a session every address answers like an unknown page. `/_tenancy-pro` is not mounted any more, and nothing for people is served on tenant hosts.

**The own switches stay.** The session is an extra condition, not a replacement. The page needs the feature, the provider, `TENANCY_PRO_CONSOLE=true`, `APP_ENV` exactly `local` or `testing`, strict mode off, a loopback caller with no forwarding header, and `Sec-Fetch-Site` `none` or `same-origin`. A refused switch still fails boot. The feature `central-console` turns `admin-console` on. `TENANCY_PRO_CONSOLE_HOST` is gone: the host is the Admin Console's. With `TENANCY_PRO_ADMIN` off there is no page; boot warns and goes on, so that the commands can still run.

**The link stays while the page is off.** Owners always see "Tests". While the page is off, `/tenancy-pro/tests` is a normal console page with one sentence that says how to turn it on; everything below it is unknown. The sentence names settings, never values.

**Audit.** Each `POST` writes `started` first and a second row afterwards (`tests.start`, `tests.stop`, `tests.reset`, `tests.render`). For a run, `done` means that it was started; its result is on the page. A start that finds no free place (429) starts nothing and leaves no row. "Run every test" writes two rows for each square.

**Sessions and long runs.** The page's own reads never extend the idle limit; opening a page and every `POST` do. When the session ends during a run, the run goes on and the server keeps its row. Admission comes before the row is read, so an ended session cannot use it up. The open page asks again every few seconds and receives the row after a new sign-in in the same browser. A run belongs to the operator who started it: only that name can read its row or stop it, and everybody else gets the answer of a number that was never given. The board, the events and the traffic show what all owners did. At most 256 finished rows are kept, in memory: a restart loses them.

**Tenant probes.** The server calls them on the tenants' own hosts, where the console's cookie does not exist. Their address holds a part, and each request a pass, that are both derived from `TENANCY_PRO_ADMIN_TOKEN` with an HMAC. Without the address there is only the application's unknown page; without the pass a 404. The console asks with a client of its own, which follows no redirect, uses no proxy and has none of the application's client hooks, and sends the pass only to an address of a probe. Shown texts replace the secret part with `probe` and the pass with `pass`.

**The browser.** The page keeps its look and gets the console's header. The console's Content-Security-Policy is unchanged. The scripts read the API address and the CSRF token from attributes of `body`; the token goes in the form field `csrf`, as in every form of the console.

**The demo.** `TenancyConsoleProvider::demo()` brings both providers and keeps the console's tables in its own registry file, so an application still has only the crate line and the provider line. `tenancy:demo-link` prints the missing `.env` lines and, once they are there, a sign-in link for the owner `demo`. The demo turns the second factor off, which ADR-0013 allows only on a loopback host with loopback clients. The command makes the operator `demo` only when the test page is on and is the demo's own; in an application with its own console, and outside `local` and `testing`, it refuses with one sentence and changes nothing.
