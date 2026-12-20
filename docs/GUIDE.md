# laravel-rust-tenancy-pro: user guide

laravel-rust-tenancy-pro lets one Laravel Rust application serve many customers (tenants). Each tenant gets its own database, so one customer's data never mixes with another's. It also lets each tenant use only the ERP modules it has bought. This guide is a first draft. Features marked **(planned)** are not built yet.

**Contents:** [What you can do](#what-you-can-do) · [Install](#install) · [First steps](#first-steps) · [Everyday tasks](#everyday-tasks) · [Configuration](#configuration) · [Troubleshooting](#troubleshooting) · [FAQ](#faq) · [Glossary](#glossary)

## What you can do
| Feature | What it gives you | Status |
|---|---|---|
| Tenant database per customer | Each tenant's data lives in its own database | partly ready: the connection and pool code exists; the request path that picks the tenant is (planned) |
| Safe refusal | A request with no known tenant gets a 404. It never reaches the central database by accident | ready. `TenancyServiceProvider::new()` alone answers `web` and `api` with 404; `with_http(resolver, tenancy)` serves tenant requests |
| Strict configuration check | The application will not start with a bad tenancy setting | ready |
| Per-tenant module list | A tenant sees only the modules it has enabled | partly ready: the module list and migration planning exist |
| Migrate one tenant | Run the new migrations for one tenant with `tenant:migrate` | command ready; it needs your app to supply the database backend |
| Check pending work | See which migrations or seeders are waiting with `tenancy:check` | command ready; it needs the same backend |
| Look up a tenant by domain | Find the tenant for `shop.example.com` | the lookup code exists; loading from the central database is (planned) |
| Suspend or block a tenant | Stop a tenant from being served | (planned) |
| Create and drop tenant databases | Provision a tenant's database from the app | (planned) |
| Tenant cache, sessions, queues, mail, files | Keep these separate per tenant | (planned) |
| Tenant domains with custom names | Let a tenant use its own domain | (planned; see the host trust note in [ARCHITECTURE.md](ARCHITECTURE.md)) |

## Install
**You need:**
- Rust 1.99 or later. Check with `rustc --version`. It should show `rustc 1.99` or a newer version.
- Cargo, which comes with Rust. Check with `cargo --version`.
- A MySQL server, for the database features (the `mysql` feature). The crate does not yet state a tested server version.
- A Laravel Rust 0.3.0 application (the crate depends on `laravel-rust` 0.3.0).

1. Add the crate to your application's `Cargo.toml`. This crate is not published to crates.io by this project yet, so use the path to your local copy:
   ```toml
   [dependencies]
   laravel-rust-tenancy-pro = { path = "../laravel-rust-tenancy-pro", features = ["mysql"] }
   ```
   Use `features = ["laravel"]` instead if you do not need MySQL.

2. Build the project to check that everything resolves:
   ```
   cargo build
   ```
   You should see a line ending in `Finished` and no errors.

3. Add the tenancy provider to your application. Its module path is `laravel_rust_tenancy_pro::TenancyServiceProvider`. `new()` alone answers every `web` and `api` route with 404, so also call `with_http` to serve tenant requests:
   ```rust
   let tenancy = TenantConnection::from_config(&config)?;
   Application::configure()
       .with_providers(|providers| {
           providers.add(
               laravel_rust_tenancy_pro::TenancyServiceProvider::new()
                   .with_http(resolver, tenancy),
           );
       })
       .run()
   ```
   `resolver` is your tenant resolver middleware: it puts the request's tenant into the request, or leaves it out when there is no tenant. `config` is the loaded `TenancyConfig`. `with_http` runs the resolver, then `TenantConnection`, before the other middleware of each group.

## First steps
The shortest path to a running application is the example app in `examples/basic`. It starts the application with the tenancy provider and one route.

1. Open a terminal in the example folder:
   ```
   cd examples/basic
   ```
2. Start it:
   ```
   cargo run
   ```
   The application starts and serves its routes. If a tenancy setting is wrong, it stops and lists each problem.
3. Call the status route from another terminal:
   ```
   curl -i http://<address printed at startup>/api/tenancy/status
   ```
   Expected: `HTTP/1.1 404`

   The example builds the provider with `new()` only, and its route is in the `api` group, so the group answers 404 before the route runs. This status was derived from the crate source; it was not captured by running the example while this guide was written. Check the address in the startup output.

Note: the example's route does not show tenancy working. It shows that the provider refuses requests without a tenant. The body `laravel-rust-tenancy-pro: provider booted` is never returned by the example as built. To see a route answer, add `with_http` (see step 3 of Install).

## Everyday tasks

### Check your tenancy settings before you deploy
1. Set the `TENANCY_PRO_*` variables you need (see [Configuration](#configuration)).
2. Start the application. A bad value stops the start with a message such as `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true`.
3. Fix each listed problem and start again.

### Migrate one tenant
The command runs the migrations for the modules that tenant has enabled. It does not touch other tenants.

1. Preview what would run:
   ```
   tenant:migrate --domain=shop.example.com --dry-run
   ```
   It prints `Pending before:` with the list. Nothing is written.
2. Run it:
   ```
   tenant:migrate --domain=shop.example.com
   ```
   It prints `Pending after: none` when all migrations are applied. Running it again does nothing new.

If the domain belongs to no tenant, the command stops with `no tenant owns the domain`. It never runs on the central database instead.

Your application must register a `TenancyBackend` for these commands (see the module docs in `src/commands.rs`). The crate does not ship one yet. Without it, the command fails with the container's error and writes nothing.

### See what is waiting
1. For one tenant:
   ```
   tenancy:check --domain=shop.example.com
   ```
2. For every tenant and the central database:
   ```
   tenancy:check
   ```
The command only reads. It lists pending migrations and seeders, for example `pending seeders: inventory`.

### Turn on strict mode (the default)
Strict mode is on by default. Leave `TENANCY_PRO_STRICT_MODE` as `true`. A request with no known tenant then gets a 404. The central fallback cannot be turned on together with strict mode.

### Suspend a tenant (planned)
Stopping a tenant from being served is planned. The status values exist (`Active`, `Inactive`, `Suspended`, `Blocked`), and only `Active` tenants are served. No command changes a status yet.

## Configuration
All settings are environment variables. Each one has a default, so you only set what you need.

| Setting | What it does | Default | Example |
|---|---|---|---|
| `TENANCY_PRO_ENABLED` | Turns tenancy on. When off, no tenant is resolved | `true` | `false` |
| `TENANCY_PRO_STRICT_MODE` | A request with no tenant is refused. The central DB is never used silently | `true` | `true` |
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` | Lets tenant-less requests use the central DB. Refused while strict mode is on | `false` | `false` |
| `TENANCY_PRO_DB_PREFIX` | Prefix for tenant database names. Letters, digits and `_`, at most 32 characters | `tenant_` | `tenant_` |
| `TENANCY_PRO_POOL_MAX_CONNECTIONS` | Connections one tenant may open. At least 1 | `3` | `3` |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS` | Connections all tenants may open together. Not less than the per-tenant value | `300` | `300` |
| `TENANCY_PRO_MAX_ACTIVE_POOLS` | Tenant pools open at once. The idle pool used least recently closes first. At least 1 | `100` | `100` |
| `TENANCY_PRO_POOL_IDLE_TIMEOUT` | Seconds an unused tenant pool stays open | `300` | `300` |
| `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | Seconds a request waits for a connection | `10` | `10` |
| `TENANCY_PRO_CACHE_TTL` | Seconds a found tenant stays in the cache | `300` | `300` |
| `TENANCY_PRO_NEGATIVE_CACHE_TTL` | Seconds an unknown host is remembered | `60` | `60` |
| `TENANCY_PRO_CACHE_MAX_ENTRIES` | Tenants the cache may hold. At least 1 | `10000` | `10000` |

Notes:
- `TENANCY_PRO_RESOLVER` (domain, path or header) is recognized by the code but not read from the environment yet (planned).
- The PHP package uses other names for some of these settings. See [FEATURE_PARITY.md](FEATURE_PARITY.md).

## Troubleshooting
| You see | Why | Fix |
|---|---|---|
| `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true` | Both settings are on. Strict mode forbids the fallback | Remove `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` or set it to `false` |
| `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS must be at least TENANCY_PRO_POOL_MAX_CONNECTIONS` | The total is smaller than one tenant's limit | Raise the total or lower the per-tenant value |
| `TENANCY_PRO_DB_PREFIX must be at most 32 characters of [A-Za-z0-9_]` | The prefix has another character or is too long | Use letters, digits and `_` only |
| `no tenant owns the domain ...` | No tenant has this domain in the central DB | Check the spelling. Add the domain to the tenant first |
| `invalid domain: ...` | The host has a port in the wrong place, a path, a wildcard, an IP address or another invalid part | Give only the host name, for example `shop.example.com` |
| `tenant connections are busy; retry later` (HTTP 503) | All tenant connection slots are in use | Wait and retry. Raise `TENANCY_PRO_MAX_ACTIVE_POOLS` or the connection limits if this is common |
| `no tenant for this request` or HTTP 404 | The request did not match an active tenant | Check the host name and that the tenant is `Active` |
| `tenant database settings are invalid` (HTTP 500) | The tenant's database host or port cannot be used | Check the tenant's database host and port settings |
| The `tenant:migrate` command fails with a container error | No database backend is registered in your application | Register a `TenancyBackend` in your application (see `src/commands.rs`) |

## FAQ
**Does a request for an unknown domain ever reach the main database?**
No, in strict mode, which is the default. The request gets a 404. The central fallback exists only as a setting that strict mode refuses.

**Can two tenants see each other's data?**
Each tenant's queries run on its own connection, and the application's default database is not changed. The live MySQL test that checks this is marked `#[ignore]` and needs a running server, so it is not part of the normal test run.

**Do I need MySQL to try the crate?**
You need MySQL for the database features. The `laravel` feature alone builds the framework parts without the MySQL driver. Without the `laravel` feature, only the core types are available.

**Why is a tenant's password never shown in logs?**
Passwords are stored in a `Secret` value. It prints `[redacted]` in both debug and normal output, and it cannot be turned into JSON.

**Why does a disabled module keep its tables?**
Dropping a module's tables would delete data. Disabling a module hides its routes and stops its future migrations. The tables stay (decision D-003 in [ARCHITECTURE.md](ARCHITECTURE.md) and the decision log).

**Can I use tenant custom domains?**
Not fully yet. The framework's host check rejects unknown hosts outside `local` and `testing` (see the host trust note in [ARCHITECTURE.md](ARCHITECTURE.md)).

## Glossary
- **Tenant**: one customer of your application. It has its own database and its own domain.
- **Central database**: the shared database. It holds the list of tenants, their domains and their modules. Tenant data never lives there.
- **Domain**: the host name a tenant uses, such as `shop.example.com`. The crate lowercases it and removes the port.
- **Module**: a group of features, such as a sales module. A tenant enables the modules it needs.
- **Migration**: a script that changes a database's tables. Tenants run only the migrations of their own modules.
- **Seeder**: a script that adds starting data. Seeders run only when needed, and the central and tenant seeders are kept apart.
- **Strict mode**: the setting that refuses requests with no tenant. It is on by default.
- **Pool**: a set of open database connections kept for one tenant.
- **Secret**: a value, such as a password, that the code hides when it prints.

More detail: [Architecture](ARCHITECTURE.md) · [How it works](LOGIC.md) · [Files](STRUCTURE.md) · [Decisions](DECISIONS/README.md)
