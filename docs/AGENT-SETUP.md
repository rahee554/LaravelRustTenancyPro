# AI agent runbook: TenancyPro in a Laravel Rust app

Follow this file top to bottom. Each step has a command or a code block, and an expected result.

- Crate: `laravel-rust-tenancy-pro` (library `laravel_rust_tenancy_pro`), version `0.1.0-beta.1` in `Cargo.toml`.
- Framework: `laravel-rust` `0.5.0` (the crate targets it; features `database-mysql`).
- Verified against: crate source `src/` and the framework 0.5.0 source (`laravel-rust-*-0.5.0`). Citations below were re-checked against 0.5.0.
- On 2026-12-24 the wiring of step 6 and the commands of steps 3 and 8 to 10 ran against a throw-away MariaDB 10.4 server, from an empty server to a dropped tenant (`tests/agent_setup_wiring/live.rs`). They ran inside a test application, not through `cargo run`, and not against MySQL 8. Every item marked **NOT VERIFIED** must be checked by building and running it.
- Companion docs: [MIGRATE-EXISTING-APP.md](MIGRATE-EXISTING-APP.md) (existing apps), [AI-GUIDE.md](AI-GUIDE.md) (rules), [ISOLATION.md](ISOLATION.md) (tenant code rules).

Placeholders in angle brackets, for example `<CRATE_PATH>`, must be replaced. Nothing else is a placeholder.

---

## 0. Decision tree

```
Does the app already have a database with data?
├── No  -> Path A: new app (about 60 seconds). Go to step 1.
└── Yes -> Path B: existing app. Read MIGRATE-EXISTING-APP.md first,
           then run steps 1 to 9 here.

Where does each tenant's data live?
├── Its own database (default)           -> dedicated mode. Steps below use this.
└── One shared database, rows per tenant -> default mode. PostgreSQL only, off by default.
                                            Read ADR-0014, then GUIDE.md, "Keep many
                                            tenants in one database". On another engine
                                            use dedicated mode.
```

## 1. Prerequisites

```shell
rustc --version
cargo --version
```

Expected: `rustc` 1.99 or later (`rust-version = "1.99"` in the crate's `Cargo.toml`), edition 2024.

Database server: MySQL or MariaDB. For MariaDB write `DATABASE_URL=mariadb://...`, not `mysql://`: the two need different SQL, and step 6 reads the choice from that address. With `mysql://` on a MariaDB server every tenant page answers 500, because the session cannot be saved. Per-tenant database users (`--username`) need MySQL 8.0.18 or later.

Database account rules:
- The central connection needs to read and write the central tables.
- Dedicated tenants need a connection with `CREATE DATABASE` (it is the admin connection; `MysqlSettings::admin_connection`, default = central connection). `CREATE USER` and `GRANT` are needed only if per-tenant users are enabled. An owner can store this login encrypted in the Admin Console instead (**Databases**, **Root logins**; see [GUIDE.md](GUIDE.md)).

Crate location: `<CRATE_PATH>` is the directory that contains this crate's `Cargo.toml`.

## 2. Cargo.toml

Add both dependencies. Use the exact version `0.1.0-beta.1` from crates.io.

```toml
[dependencies]
laravel-rust = { version = "0.5.0", default-features = false, features = ["database-mysql"] }
laravel-rust-tenancy-pro = { path = "<CRATE_PATH>", features = ["mysql"] }
```

Feature meanings (`Cargo.toml` of the crate):
- `laravel` enables the framework integration and `laravel-rust/database-mysql`.
- `mysql` enables `laravel` plus the MySQL backend (`src/mysql/`).
- `redis` is needed only for `TENANCY_PRO_CACHE_BACKEND=redis` (the `tenant` cache store).

Verify:

```shell
cargo check
```

Expected: the last line is `Finished` (standard cargo output). **NOT VERIFIED** for this crate in the current environment.

## 3. Environment variables

Put these in `.env` at the application root. Use real values for the placeholders. Never commit the file.

```dotenv
# Framework database. DB_CONNECTION names the central connection. Use the same name in step 6.
DB_CONNECTION=mysql
# For a MariaDB server write mariadb:// here (see step 1).
DATABASE_URL=mysql://CENTRAL_USER:CENTRAL_PASSWORD@127.0.0.1:3306/CENTRAL_DATABASE

# Required. Strict mode refuses the cookie driver (src/session/check.rs).
SESSION_DRIVER=database
# Leave these unset: SESSION_CONNECTION, SESSION_TABLE with a schema prefix, SESSION_DOMAIN.

# TenancyPro. Values shown are the defaults from src/config.rs.
TENANCY_PRO_STRICT_MODE=true
TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=false
TENANCY_PRO_RESOLVER=domain
TENANCY_PRO_POOL_MAX_CONNECTIONS=3
TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS=300
TENANCY_PRO_MAX_ACTIVE_POOLS=100
TENANCY_PRO_POOL_IDLE_TIMEOUT=300
TENANCY_PRO_POOL_ACQUIRE_TIMEOUT=10
# Not a default: a tenant uses only a database marked as its own. tenant:create marks new ones.
# With tenants from before: leave it out, run `tenant:mark --all`, then `tenant:mark --all --apply`,
# then add it.
TENANCY_PRO_DATABASE_IDENTITY=true

# Optional: one existing directory for all backups, best on another disk. Without it they go to
# storage/tenants/<id>/backups/ (src/backups.rs).
# TENANCY_PRO_BACKUP_DIR=/absolute/path/to/tenant-backups
# Optional overrides for the dump and client programs (src/backups/settings.rs).
# TENANCY_PRO_MYSQLDUMP=mysqldump
# TENANCY_PRO_MYSQL=mysql
# Seconds one dump or restore may take before it is killed (default 1800).
# TENANCY_PRO_BACKUP_TIMEOUT=7200
```

App-defined variables used by step 6. The crate reads none of them:

```dotenv
CENTRAL_DB_NAME=CENTRAL_DATABASE
CENTRAL_DOMAIN=central.example.test
TENANT_DB_HOST=127.0.0.1:3306
TENANT_DB_USERNAME=TENANT_SERVER_USER
TENANT_DB_PASSWORD=TENANT_SERVER_PASSWORD
```

Rules:
- `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true` is refused while `TENANCY_PRO_STRICT_MODE=true`. Boot fails.
- `TENANCY_PRO_RESOLVER` (default `domain`) names the strategy. Step 6 passes `config.resolver_kind()` and `config.resolver_options()` to `resolver::build_with`, which applies the base domains and reserved names. An unknown name stops boot. Step 6 names no trusted proxy, so `header`, `query` and `origin` refuse every request; pass the proxy addresses to `build_with`.
- The cache variables `TENANCY_PRO_CACHE_TTL`, `TENANCY_PRO_NEGATIVE_CACHE_TTL` and `TENANCY_PRO_CACHE_MAX_ENTRIES` configure the request-path `TenantRegistry` (`src/config.rs:75-82`, `src/middleware/resolution.rs:186`). A TTL of 0 turns that cache off. These and `TENANCY_PRO_ENABLED` apply only when the middleware is built with `InitializeTenancy::from_config` (step 6 does); `InitializeTenancy::new` uses the defaults.
- `TENANCY_PRO_ENABLED=false` makes every route in the `web` and `api` groups answer 404, central ones included. Routes registered with `Routing::routes` still answer (`src/provider.rs:139-151`).

Check (boot fails with a message when a value is invalid):

```shell
cargo run -- migrate --database=mysql
```

`mysql` is the central connection name, the value of `DB_CONNECTION`. Always pass it: once the provider of step 4 is registered, the default connection refuses every query outside a tenant, so `migrate`, `migrate:status` and `migrate:fresh` without `--database` stop with ``database connection `tenancy-pro:no-tenant-scope` isn't defined`` and change nothing (`src/database/fail_closed.rs`; test `tests/central_commands.rs`). Pass it to `db:seed` too: a seeder's queries use that connection.

Expected: the framework runs the central migrations. The crate's central migrations are registered by the provider in step 4 (`src/migrations.rs`). Their names include `create_tenants_table` and `create_domains_table` (`src/migrations.rs` test).

## 4. Register the provider (new app, minimal)

`src/main.rs`:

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

This is the same shape as `examples/basic/src/main.rs`. `TenancyServiceProvider::new()` does configuration, commands and boot checks only. Every `web` and `api` route answers 404 until step 6 adds `with_http`. That is correct by design (`src/provider.rs`).

What the provider does (verified in `src/provider.rs`):
- `config` discovers the `TenancyConfig` section from `TENANCY_PRO_*`.
- `register` adds central migrations, the commands (`tenant:migrate`, `tenancy:check`, `tenant:seed`, and the admin, status, module, maintenance, server, backup and delete commands), and the `web`/`api` middleware groups.
- `boot` refuses to start on invalid configuration, and refuses session settings that are unsafe in strict mode.

## 5. Central and tenant migrations are separate

| Registry | Runs on | Who adds it | Command |
|---|---|---|---|
| Central (`app.migrations()`) | central database only | the provider adds the crate's central schema; the app adds its own central tables | `cargo run -- migrate --database=mysql` |
| Tenant (`ModuleMigrations`) | each tenant database, only for its enabled modules | the app, step 6 | `cargo run -- tenant:migrate --domain=<host>` |

Rules:
- Never add a tenant table migration to `app.migrations()`. The framework's `migrate` runs every migration in the set it is given, so a tenant table would be created on the central database (`laravel-rust-0.5.0/docs/migrations.md`, "Running migrations").
- The crate's central tables are `tenants`, `domains`, `tenant_seed_ledger`, `tenant_modules`, `tenant_types`, `tenant_module_exceptions`, and the database-settings columns on `tenants` (`database_mode`, `db_host`, `db_port`, `db_username`, `db_password`, `provisioning`) (`src/database/migrations/`).

## 6. Wire the tenancy services (dedicated mode)

Create `src/tenancy.rs`. It is the only place that builds the tenancy stack.

**Two ways to name modules.** If different kinds of tenant need different tables or columns, use one JSON file: [MODULES.md](MODULES.md) (`AppModules::from_json`, one folder for all tenant migrations, types of tenant). Do this step as written, then replace the `catalog` and `modules` lines and `ModuleSeeders::new()` below by `let m = modules()?;` and `MysqlTenancy::new(settings, m.catalog, m.migrations, m.seeders)`. The code below names the modules in Rust, which is enough when all tenants are alike. Do not mix the two.

Migration folders the app must create for the Rust way, one per module:
- `src/tenant_migrations/core/`: the core tenant tables. `CORE` is always included in every tenant (`ModuleCatalog::new` adds it, `src/modules.rs`).
- `src/tenant_migrations/inventory/`: one folder per module key.

**The core folder must create the `sessions` table.** With `SESSION_DRIVER=database` each tenant's sessions live in that tenant's own database, so without the table every tenant page answers 500 (`Table '...sessions' doesn't exist`). Add this one-line file:

```rust
// src/tenant_migrations/core/2026_01_01_000001_create_sessions_table.rs
laravel::session::table!();
```

With `CACHE_STORE=tenant` and `TENANCY_PRO_CACHE_BACKEND=database`, put `laravel::cache::tables!();` in the central migrations instead. With `CACHE_STORE=database`, add another file with `laravel::cache::tables!();` for the same reason. The `sessions` migration a new framework app already has runs on the central database only.

```rust
// src/tenancy.rs
use std::error::Error;

use laravel::config::Env;
use laravel::container::Registrar;
use laravel::routing::Router;
use laravel_rust_tenancy_pro::config::TenancyConfig;
use laravel_rust_tenancy_pro::middleware::InitializeTenancy;
use laravel_rust_tenancy_pro::mysql::{MysqlSettings, MysqlTenancy, ServerDefaults};
use laravel_rust_tenancy_pro::resolver::{TenantResolver, build_with};
use laravel_rust_tenancy_pro::routes::{central_only, tenant_only};
use laravel_rust_tenancy_pro::seeding::ModuleSeeders;
use laravel_rust_tenancy_pro::{
    CORE, CentralDomains, ConnectionSettings, ModuleCatalog, ModuleMigrations, ModuleSpec, Secret,
    TenancyServiceProvider, TenantConnection,
};

laravel::db::migrations!(pub fn core_migrations = "src/tenant_migrations/core");
laravel::db::migrations!(pub fn inventory_migrations = "src/tenant_migrations/inventory");

const TENANT_HEADER: &str = "X-Tenant";

#[derive(Clone)]
pub struct Wiring {
    stack: MysqlTenancy,
    config: TenancyConfig,
    tenancy: TenantConnection,
    central_domains: Vec<String>,
}

impl Wiring {
    pub fn from_env(env: &Env) -> Result<Self, Box<dyn Error>> {
        let config = TenancyConfig::from_env(env);
        let problems = config.problems();
        if !problems.is_empty() {
            return Err(problems.join("; ").into());
        }

        let central_connection = env
            .get::<String>("DB_CONNECTION")
            .unwrap_or_else(|| "mysql".to_owned());
        let central_database = env
            .get::<String>("CENTRAL_DB_NAME")
            .ok_or("CENTRAL_DB_NAME is not set")?;
        let server = ServerDefaults {
            host: env.get::<String>("TENANT_DB_HOST").ok_or("TENANT_DB_HOST is not set")?,
            username: env.get::<String>("TENANT_DB_USERNAME").ok_or("TENANT_DB_USERNAME is not set")?,
            password: Secret::new(env.get::<String>("TENANT_DB_PASSWORD").ok_or("TENANT_DB_PASSWORD is not set")?),
        };
        let central_domains: Vec<String> = env.get::<String>("CENTRAL_DOMAIN").into_iter().collect();
        let settings = MysqlSettings::new(
            central_connection,
            central_database,
            server,
            ConnectionSettings::from_config(&config),
        )?
        // `tenant:create` refuses these as a tenant's domain.
        .with_central_domains(CentralDomains::parse(&central_domains)?);

        let catalog = ModuleCatalog::new([ModuleSpec::new("inventory")?])?;
        let modules = ModuleMigrations::new()
            .register(CORE, core_migrations)
            .register("inventory", inventory_migrations);

        let mut tenancy = TenantConnection::from_config(&config)?;
        // MariaDB needs its own SQL: without this, sessions and upserts fail there.
        if env
            .get::<String>("DATABASE_URL")
            .is_some_and(|url| url.starts_with("mariadb://"))
        {
            tenancy = tenancy.with_mariadb();
        }
        // This looks at the central database. If the tenants live on another server, or there is
        // no `DATABASE_URL`, call `with_mariadb()` when the *tenants'* server is MariaDB.

        Ok(Self {
            stack: MysqlTenancy::new(settings, catalog, modules, ModuleSeeders::new()),
            tenancy,
            config,
            central_domains,
        })
    }

    /// The resolver named by `TENANCY_PRO_RESOLVER`, with its base domains and reserved names.
    pub fn resolver(&self) -> Box<dyn TenantResolver> {
        let kind = self.config.resolver_kind().expect("checked in from_env");
        let mut options = self.config.resolver_options().expect("checked in from_env");
        // `subdomain` then never reads a central host such as `central.example.com` as a tenant.
        options.central_domains = Self::central(&self.central_domains);
        build_with(kind, TENANT_HEADER, &[], &options)
    }

    /// The provider with HTTP tenancy.
    pub fn provider(&self) -> TenancyServiceProvider {
        let resolver = InitializeTenancy::from_config(
            self.resolver(),
            self.stack.backend(),
            self.stack.loader(),
            TENANT_HEADER,
            &self.config,
        );
        TenancyServiceProvider::new().with_http(resolver, self.tenancy.clone())
    }

    /// Ports the commands and the request path read from the container.
    pub fn register(&self, app: &mut Registrar) {
        self.stack.register(app);
    }

    fn central(domains: &[String]) -> CentralDomains {
        CentralDomains::parse(domains).expect("CENTRAL_DOMAIN is a valid host")
    }

    /// Tenant routes, registered inside the provider's `web` group.
    pub fn web_routes(&self) -> impl FnOnce(&mut Router) + 'static {
        let tenancy = self.tenancy.clone();
        let domains = self.central_domains.clone();
        move |router: &mut Router| {
            tenant_only(router, &Self::central(&domains), &tenancy, |r| {
                r.get("/orders", async || "tenant orders");
            });
        }
    }

    /// Central-only routes, registered without tenancy middleware.
    pub fn central_routes(&self) -> impl FnOnce(&mut Router) + 'static {
        let domains = self.central_domains.clone();
        move |router: &mut Router| {
            central_only(router, &Self::central(&domains), |r| {
                r.get("/central/health", async || "central ok");
            })
            .expect("at least one central domain is configured");
        }
    }
}
```

Then `src/main.rs`:

```rust
mod tenancy;

use std::process::ExitCode;

use laravel::Application;
use laravel::config::Env;

fn main() -> ExitCode {
    let wiring = match tenancy::Wiring::from_env(&Env::from_process()) {
        Ok(wiring) => wiring,
        Err(err) => {
            eprintln!("tenancy configuration: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (http, services, routes) = (wiring.clone(), wiring.clone(), wiring);
    Application::configure()
        .with_providers(move |providers| {
            providers.add(http.provider());
        })
        .with_services(move |app| services.register(app))
        .with_routing(move |routing, _config| {
            routing.web(routes.web_routes());
            routing.routes(routes.central_routes());
        })
        .run()
}
```

Verified facts behind this code:
- `Env::from_process()` reads `.env` too (`laravel-rust-core-0.5.0/src/config/env.rs:67`).
- `TenancyConfig::from_env(&Env)` is generated by the `Section` derive as `pub fn` (`laravel-rust-macros-0.5.0/src/section.rs:51`).
- `with_providers` runs its closure immediately. `with_services` runs after every provider has registered (`laravel-rust-0.5.0/src/foundation/mod.rs:513,537,620`). `with_routing` gets the final configuration.
- `Routing::web` and `Routing::routes` take `FnOnce(&mut Router) + 'static` (`laravel-rust-http-0.5.0/src/routing/files.rs:26,39`).
- `InitializeTenancy` is a `Middleware`, so the blanket `IntoMiddleware` impl applies (`laravel-rust-http-0.5.0/src/http/middleware/pipeline.rs:828`).
- `Registrar::instance_as` (`laravel-rust-0.5.0/src/container/registrar.rs:570`) and the registration pattern are the ones the crate's own command tests use (`src/commands.rs`, tests).

Compiled: `tests/agent_setup_wiring.rs` holds both files above and builds with `cargo clippy --all-targets --features mysql -- -D warnings`. Only the two migration folder paths differ, because the crate has no `src/tenant_migrations/`.

The same wiring ran live (see the top of this page). Check that the app-defined env names in step 3 match the code.

## 7. Verify the wiring

```shell
cargo run -- tenancy:check
```

Expected: exit 0. It reports the central database, and each tenant if any exist. Without a registered `TenancyBackend` the command fails with the container's error and writes nothing (`src/commands.rs` doc). **NOT VERIFIED** for exact output.

```shell
cargo run -- route:list
```

Expected: the routes include `/orders` under the tenant group and `/central/health`. **NOT VERIFIED.** Note: `route:list` is the framework's command name shown in `laravel-rust-0.5.0/docs/development.md`.

### Optional: the test page in the Admin Console (local only)

Only a signed-in owner may run a test. Everything (console, page, tables, demo tenants) is in the crate; add no route, page or migration to the application.

| Application | Providers, in this order | Features |
|---|---|---|
| without tenants yet | only `TenancyConsoleProvider::demo()` | `central-console`, and `mysql`, `postgres` as needed |
| with its own tenants | `TenancyServiceProvider`, `TenancyAdminProvider::new().with_central_domains(..)`, `TenancyConsoleProvider::new(ConsoleOptions::new())` | the same |

1. Demo: `APP_ENV=local` must be set. Run `cargo run -- tenancy:demo-link`. It prints the missing `.env` lines, with a new `TENANCY_PRO_ADMIN_TOKEN`. Let the owner put them into `.env`; do not repeat the token in a log or a report.
2. Demo: start the server, run the same command again and give the owner the printed link. It works once, for 10 minutes.
3. Own tenants: set `TENANCY_PRO_CONSOLE=true`, `TENANCY_PRO_STRICT_MODE=false`, `APP_ENV=local` and the `TENANCY_PRO_ADMIN_*` settings, run the central migrations, then `tenancy:admin-operator NAME --role owner` and `tenancy:admin-link NAME`.
4. The page is `/tenancy-pro/tests`. The section **Tests** says in one sentence what is missing while the page is off.

Boot fails with the reason when `TENANCY_PRO_CONSOLE=true` meets another `APP_ENV`, strict mode, `new(..)` without `TenancyAdminProvider`, or `demo()` beside a provider it brings itself.

## 8. Create the first tenant

Create the password file outside the repository, with no trailing newline (write it with `printf`). Delete it after step 8.

```shell
printf '%s' 'TENANT_DB_PASSWORD_VALUE' > /absolute/path/to/acme.pass
cargo run -- tenant:create acme --domain=acme.example.test --database=tenant_acme --username=acme_app --password-file=/absolute/path/to/acme.pass
rm /absolute/path/to/acme.pass
```

Flags (verified in `src/commands/tenant_admin.rs`):
- `id` (positional): lowercase letters, digits, `_` and `-`.
- `--domain`: the first domain, normalized as in request handling.
- `--database`: the tenant's own database name. It must not be the central database.
- `--host`, `--username`: optional. They default to the application's server (`TENANT_DB_*` in step 6).
- `--password-file`: optional. Required with `--username`, refused without it. The password stays out of argv and shell history. `--username` names a user that already exists: the command stores its login and password, and does not create it. With neither flag no user is made, unless `DbUserSettings` is enabled, which makes a generated limited user (MySQL 8.0.18 and later).

Expected: exit 0. The tenant row is created with status `inactive`, and its database is created (ADR-0008 order). The crate leaves the tenant `inactive` (`src/ops/admin.rs`, `reserve` and `finish` steps).

The tenant is not servable until it is `active`:

```shell
cargo run -- tenant:activate acme
```

`tenant:suspend acme` switches it off again (`src/commands/tenant_status.rs`).

The enum values are `active`, `inactive`, `suspended`, `blocked` (`src/database/migrations/2026_01_01_000001_create_tenants_table.rs`). Only `active` is servable (`src/tenant.rs`, `is_servable`).

## 9. Enable modules, seed, migrate

Modules are stored in `tenant_modules`. Core is implicit and is never stored. Enable one with:

```shell
cargo run -- tenant:module:enable acme inventory
```

It also enables the modules the module requires. `tenant:module:disable acme inventory` removes it; it is refused while another enabled module requires it, and module data is kept. Neither command migrates or seeds.

With a module file, `tenant:create acme --domain=acme.example.test --type=<type>` turns on the modules of the type and migrates them, so this step is only for exceptions. `tenant:module:show acme` lists what the tenant has and why. After a change of the file run `tenant:module:plan`.

Migrate the tenant, first as a dry run:

```shell
cargo run -- tenant:migrate --domain=acme.example.test --dry-run
cargo run -- tenant:migrate --domain=acme.example.test
```

Expected: the dry run lists the pending migrations of `core` and `inventory` and writes nothing. The real run applies them and records each name on the tenant's `migrations` table. A failed migration stops the run. The earlier names stay applied (`src/backend.rs`, `apply_migrations` contract). **NOT VERIFIED** for exact output.

Seed (only for a module that has a seeder registered in `ModuleSeeders`, that the tenant has enabled, for an `active` tenant):

```shell
cargo run -- tenant:seed --domain=acme.example.test --module=inventory
```

Expected: `Seeded: inventory` the first time, then `Already seeded: inventory` (`src/commands/tenant_seed/tests.rs`). Each seeder receives a `SeedTarget` and runs with a private connection to the tenant's database, `seed:tenant:<id>`, as its default connection; query `db::connection(target.connection())` to be explicit. An inactive tenant, a module that is not enabled and a module without a seeder are refused before anything runs.

Check status:

```shell
cargo run -- tenancy:check --domain=acme.example.test
cargo run -- tenant:migrate-status acme
```

Expected: no pending migrations once the migrate step completed. **NOT VERIFIED** for exact output.

## 10. Verify a tenant request

Start the server (the port is whatever the framework prints), then:

```shell
curl -i -H "Host: acme.example.test" http://127.0.0.1:PORT/orders
curl -i -H "Host: unknown.example.test" http://127.0.0.1:PORT/orders
```

Expected:
- First request: `HTTP/1.1 200` with body `tenant orders`, when the tenant is active and its modules are migrated.
- Second request: `404` with the crate's canonical not-found response. An unknown host, an inactive tenant and a missing tenant context all look the same (`src/middleware/resolution.rs`).

The live test asks for `/orders` on an active tenant (200), and on an unknown host and the central host (404).

## 11. Ports the app must provide, or the crate's MySQL backend

The MySQL backend (feature `mysql`) implements all of these. Step 6 registers them with `MysqlTenancy::register`:

| Port | Trait | Implementation | Used by |
|---|---|---|---|
| `TenancyBackend` | `src/backend.rs` | `MysqlBackend` | `tenant:migrate`, `tenancy:check`, request resolution |
| `TenantLoader` | `src/queue/worker/runtime.rs` | `MysqlTenantLoader` | request resolution, queue jobs, `tenant:seed` |
| `TenantAdmin` | `src/ops/admin.rs` | `MysqlTenantAdmin` | `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop`, `tenant:activate`, `tenant:suspend`, `tenant:maintenance` |
| `ServerDirectory` | `src/commands/server_admin/directory.rs` | `MysqlTenantAdmin` | `tenancy:server-list`, `-show`, `-status` |
| `TenantModuleStore` | `src/commands/tenant_module.rs` | `MysqlBackend` | `tenant:module:enable`, `tenant:module:disable` |
| `TenantConnections` | `src/ops/backup.rs` | `MysqlTenantConnections` | `tenant:backup`, `tenant:restore` |
| `SeedLedger` | `src/seeding.rs` | `MysqlSeedLedger` | `tenant:seed` |

`tenant:schedule-drop` and `tenant:purge-due` need a `DeletionSchedule` (`src/ops/delete.rs`). The MySQL backend registers `SqlDeletionSchedule`, which uses the central table `tenant_deletions` (package migration `000005`). Without the MySQL backend, register your own.

If you do not use the MySQL backend, implement `TenancyBackend` (six methods, `src/backend.rs`). Its `apply_migrations` must take a per-target lock and skip names already recorded. Register it with `app.instance_as::<dyn TenancyBackend>(...)`.

Job runtime (not wired by the provider):
- `TenantJobRuntime::new(loader, pools, settings)` (`src/queue/worker/runtime.rs`). Pass `tenancy.pools().clone()` (the `TenantConnection` budget) and `tenancy.settings()`, then `.with_engine(tenancy.engines().clone())` so jobs open the same engines as requests (ADR-0009, ADR-0012). When omitted, each job uses the engines registered in the container and fails closed when there are none; it never assumes MySQL.
- `tenant:seed`, `tenant:backup`, `tenant:restore` and `tenant:purge-due --execute` take the engines from the container (`TenantEngines`, or one `TenantEngine`) and use the one stored with the tenant (`tenants.db_engine`; `NULL` is the default engine). `with_http` registers the layer's engines; without `with_http`, call `app.instance(TenantEngine::MySql)` (or `MariaDb`, or the SQLite engine) or the commands fail closed.
- Attaching it to the framework's queue worker was **NOT VERIFIED**. Treat it as app work.

Mail, storage, cache and broadcasting: the crate has helpers (`src/mail.rs`, `src/storage.rs`, `src/cache.rs`, `src/broadcasting.rs`). The provider wires only the cache store `tenant` (`CACHE_STORE=tenant`, see [GUIDE.md](GUIDE.md)), not the others. Read [ISOLATION.md](ISOLATION.md) and the relevant ADR before use. Per-tenant mail transport needs a framework feature that is not built (see [ROADMAP.md](ROADMAP.md)).

## 12. Tenant routes: groups

| Group | Helper | Registered in | Runs tenancy |
|---|---|---|---|
| tenant-only | `tenant_only(router, &central, &tenant_connection, |r| {...})` | `routing.web(...)` or `routing.api(...)` | yes (already leased by the provider) |
| central-only | `central_only(router, &central, |r| {...})` (returns `Result`) | `routing.routes(...)` | no. Answers 404 on tenant hosts |
| universal, no data | `universal_no_data(router, &marker, |r| {...})` | `routing.routes(...)` | no. No tenant or central data may be used |
| universal, host split | `universal_split(router, &marker, &central, &tenant_connection, central_fn, tenant_fn)` | `routing.routes(...)` | yes, only on tenant hosts |

`universal_*` need `UniversalMarker::new(UniversalRule::NoData | HostSplit, "reason")` (`src/routes/marker.rs`). Import them from `laravel_rust_tenancy_pro::routes` and `laravel_rust_tenancy_pro::UniversalRule`.

Never register a tenant route outside `tenant_only` or a `HostSplit` universal group.

## 13. Troubleshooting

| Symptom | Cause (from source) | Fix |
|---|---|---|
| Boot fails: `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=true is refused while TENANCY_PRO_STRICT_MODE=true` | `src/config.rs` `problems()` | Set `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK=false`. Fallback is not supported. |
| Boot fails: `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS must be at least TENANCY_PRO_POOL_MAX_CONNECTIONS` | `src/config.rs` | Raise the total or lower the per-pool value. |
| Boot fails: ``unknown TENANCY_PRO_RESOLVER `...` `` | `src/resolver.rs` | Use `domain`, `subdomain`, `path`, `header`, `query` or `origin`. |
| Boot fails: `SESSION_DRIVER=cookie ... cannot be revoked` | `src/session/check.rs` | Set `SESSION_DRIVER=database`. |
| ``database connection `tenancy-pro:no-tenant-scope` isn't defined`` | A query (also one in a seeder), or a framework command such as `migrate`, ran outside a tenant without naming a connection (`src/database/fail_closed.rs`) | Commands: add `--database=<central connection>`. Code: `db::connection(&laravel::config().database.default)`. |
| The app's tests fail at boot: `SESSION_DRIVER=memory stores every tenant's sessions in one place` | A new framework app sets `memory` in `src/testing.rs`, over `.env` | Set `("SESSION_DRIVER", "database")` in that list. |
| Boot fails: `SESSION_CONNECTION is set` / `SESSION_DOMAIN is set` / `SESSION_TABLE names a schema` | `src/session/check.rs` | Unset that variable, or use an unqualified table name. |
| Every tenant route returns 404 | Provider has no `with_http` (step 4), or the host is not a tenant, or the tenant is not `active` | Use step 6. Check `tenants.domain` and `tenants.status`. |
| Setting `TENANCY_PRO_RESOLVER` changes nothing | The application builds the resolver with a fixed kind | Pass `config.resolver_kind()` and `config.resolver_options()` to `resolver::build_with` (step 6). |
| A tenant page answers 500: `Table '<tenant database>.sessions' doesn't exist` | The tenant database has no `sessions` table | Add the migration of step 6 to the core folder, then run `tenant:migrate` for each tenant. |
| A tenant page answers 500: `You have an error in your SQL syntax ... near 'as `excluded` on duplicate key update` | A MariaDB server used through the MySQL driver | Set `DATABASE_URL=mariadb://...` and build the layer with `TenantConnection::with_mariadb()` (step 6 does both). |
| A tenant you just activated still answers 404, or a suspended one is still served | The running server read the tenant before the change. It compares the status of the tenants it holds with the table about every 30 seconds | Wait 30 seconds, or restart the server while you develop. |
| `tenant:maintenance on` fails: `it is saved, but visitors do not see it` | Nothing in this application asks about maintenance; the text names the missing line (`src/request_path.rs`) | Add the line it names (step 4), then run the command again. |
| Setting `TENANCY_PRO_ENABLED=false` makes every route in the `web` and `api` groups answer 404, central ones included | Read at boot (`src/provider.rs:139-151`) | Set it to `true` (the default). |
| `tenant:create` refuses: `refusing: the database host is invalid` | `--host` is not `host[:port]` | Fix the host. |
| `tenant:create` refuses: `--username needs --password-file` or `--password-file is only used with --username` | `--username` without `--password-file`, or the reverse | Pass both or neither. |
| `tenant:create` refuses with a policy message | `new_tenant_mode` not allowed by policy (`MysqlSettings::with_modes`) | Leave `with_modes` at its default for a database per tenant. A shared database needs PostgreSQL and the setup in the user guide, "Keep many tenants in one database". |
| A command fails with the container's error and writes nothing | `TenancyBackend` or `TenantAdmin` not registered | Complete step 6 `register`. |
| `module X is enabled but has no migrations registered` | Module key in `tenant_modules` has no `ModuleMigrations` entry | Register the module in `ModuleMigrations` (step 6). |
| `tenant:seed`: `no tenant owns the domain` | Domain not in `domains` | Insert the domain row, or use the correct host. |
| `tenant:drop` refuses: `tenant ... is active; suspend, block or deactivate it first` | Drop needs a non-active tenant | Run `tenant:suspend <id>`, then `tenant:schedule-drop <id> --confirm=<id>`. |
| `tenant:backup` fails: `TENANCY_PRO_BACKUP_DIR is not set` | `TenancyServiceProvider` is not registered, so there is no default directory | Register the provider, or set the variable (step 3). |
| `no engine of the tenant databases is registered` | `with_http` is not used and no `TenantEngine` or `BackupEngine` is registered | `app.instance(TenantEngine::MySql)`, or the engine your tenants are on. |
| Every page of a tenant answers 500 `tenant database settings are invalid`, and the log has `tenancy_pro::identity` | `TENANCY_PRO_DATABASE_IDENTITY=true` and its database has no mark or another tenant's (`src/identity.rs`) | Run `tenant:mark <id>`: it names the reason. No mark: add `--apply` when the database is the right one. Another tenant's: correct the row in `tenants`. |
| Migration stops partway | A migration failed. Earlier names stay applied | Fix the migration, run `tenant:migrate` again. |
| Tenant requests refused under load | The pool budget is exhausted (`src/middleware/layer.rs` refuses the request). Limits: `TENANCY_PRO_MAX_ACTIVE_POOLS`, `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS`, `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT` | Raise the limits within the server's connection capacity; see `src/pool/limits.rs`. |
| Error: `tenant uses the shared database (default mode), which is not enabled or not supported here` | The tenant row has `database_mode = default` (`src/mysql/row.rs`), and the policy is off or the command needs a database of the tenant's own | Create the tenant in dedicated mode and copy its data, or set up the shared PostgreSQL database (ADR-0014). |

## 14. Final checklist

- [ ] `cargo check` finishes (dependencies resolve, `mysql` feature on).
- [ ] `.env` has `DB_CONNECTION`, `DATABASE_URL`, `SESSION_DRIVER=database`, `TENANCY_PRO_*` (step 3). No secret is committed.
- [ ] `TENANCY_PRO_ALLOW_CENTRAL_FALLBACK` is `false` (or unset).
- [ ] Central migrations ran: `cargo run -- migrate --database=mysql`.
- [ ] `src/testing.rs` sets `("SESSION_DRIVER", "database")`, so the app's own tests boot.
- [ ] Tenant migration folders exist, the core folder creates the `sessions` table, and `CORE` is registered in `ModuleMigrations`.
- [ ] `TenancyServiceProvider::new().with_http(...)` is registered (step 6).
- [ ] No tenant migration is in `app.migrations()`.
- [ ] `tenancy:check` exits 0.
- [ ] One tenant is created, `active`, with its modules enabled and migrated.
- [ ] A request with that tenant's host returns 200 and an unknown host returns 404.
- [ ] No password appears in logs, `Debug` output or a committed file. The password file was deleted.
- [ ] `cargo fmt --all -- --check`, `cargo clippy --all-targets --features mysql -- -D warnings` and `cargo test --features mysql` were run in the crate, and the real output was recorded (the MySQL integration tests need a server; see README).
