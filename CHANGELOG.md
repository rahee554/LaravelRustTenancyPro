# Changelog

All notable changes to `laravel-rust-tenancy-pro` are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows [Semantic Versioning](https://semver.org/).

## [0.1.0-beta.1] - 2026-12-25

First public beta. The API may still change before 0.1.0. Use it for trials and staging, not yet for production data without a tested backup and restore plan.

Install with the exact version. Cargo does not pick a pre-release for `"0.1"`:

```toml
[dependencies]
laravel-rust-tenancy-pro = "0.1.0-beta.1"
```

Requires Rust 1.99 or newer (edition 2024) and `laravel-rust` 0.5.0.

### Changed and fixed before publishing

- **Root logins in the Admin Console** (`/tenancy-pro/databases/logins`, owner only, needs `TENANCY_PRO_ADMIN_DANGEROUS=true`): store, test, replace and remove the MySQL, MariaDB or PostgreSQL administrator login that creates and drops tenant databases and users. The whole login is stored encrypted (AES-256-GCM with `TENANCY_PRO_ROOT_KEY`, or the application's cipher with `APP_KEY`), its password is never shown again, and each change is audited without it. A stored login that cannot be decrypted or used stops the work; nothing falls back to the configured connection. Without a stored login nothing changes. Run `migrate` on the central database: there is a new table, `tenancy_root_logins`. `src/root_login/`, `src/admin_console/pages/root_login.rs`.
- **Behaviour change:** `tenant:drop <id> --confirm=<id>` no longer drops. It prints the `tenant:schedule-drop` command. `--now` drops at once after a backup, and `--now --no-backup` without one. Both, and `tenant:purge-due --execute --no-backup`, hold the tenant's lock until the drop has returned: they are refused while a backup or restore runs, and no restore can put a database back after the drop. A tenant whose creation did not finish and made no database is refused by a purge; `--now --no-backup` removes its record and leaves a database or file of that name alone. `src/commands/tenant_drop.rs`, `src/ops/delete/now.rs`; `tests/commands_admin.rs`, `tests/sqlite_commands.rs`.
- **Behaviour change:** `TenancyModules::with_backend` (feature `sqlite`) also registers a `TenantAdmin` and a `DeletionSchedule`, so every `tenant:*` command works in an application with SQLite tenants only. It replaces an admin registered before it. New: `TenancyModules::with_central_domains`. `tests/sqlite_commands.rs`.
- `tenancy:install --engine=postgres` and `--engine=sqlite`, and a printed step for the Admin Console. `tests/setup_sqlite.rs`, `tests/setup_postgres.rs`.
- `tenant:migrate <id>` and `tenant:migrate --all`, with a result for each tenant. `src/commands/tenant_migrate.rs`.
- `tenant:module:rules`: show, preview and save which modules tenants get. `src/commands/tenant_module/rules.rs`.
- **Maintenance reaches the visitors by itself.** `TenancyServiceProvider` now checks maintenance in front of everything else: every address of a tenant in maintenance leads to its `/maintenance` page (302, 303 after a form; 503 JSON for a request that wants or sends JSON; the page itself answers 503 with `Retry-After`; all `no-store`). Before, an application had to call `InitializeTenancy::with_maintenance`; the installed template did not, so the command reported success while the site stayed open. The page has the tenant's name, homepage colour and logo, and can be replaced through `MaintenancePage` (`src/middleware/maintenance/`, `src/request_path.rs`; tests: `tests/maintenance_front.rs`, `tests/agent_setup_wiring/maintenance.rs`).
- `tenant:maintenance on` and the button of the Admin Console fail with the missing line when no request of the application would ask about maintenance. `tenant:doctor` checks it too.
- A suspended, activated or deleted tenant is followed by other server processes within about 30 seconds, not after up to 300: one small query for each process, only while tenants are cached (`src/middleware/resolution/status_watch.rs`).
- **Behaviour change:** maintenance is read from the central connection of `MysqlTenancy` or `PostgresTenancy`, else from the default connection. If yours is another, register a `MaintenanceCache` of your own in `with_services`. `TenancyServiceProvider::with_http` needs a resolver step that is `'static`.
- Fixed: work with an old record of a tenant that has moved, also between its own and the shared database, no longer reaches the previous database. `run_each` and jobs read the tenant again.
- Fixed: `SharedDatabase::run` refuses a tenant that has its own database.
- Fixed: a SQLite tenant whose deletion was cut off is finished or put back by itself; a purge, also one without a backup, removes files that a crash left behind. The central database file cannot be dropped.
- The Admin Console says before a restore or purge what the backup leaves out.
- `TENANCY_PRO_DATABASE_IDENTITY` (off by default) and `tenant:mark`: a tenant uses only a database that is marked as its own, on all four engines. `tenant:create` marks new databases and `tenant:restore` puts the mark back. `tenant:drop`, `tenant:migrate-fresh`, `tenant:backup` and `tenant:restore` refuse a database with another tenant's mark, also with the setting off (`src/identity.rs`, `tests/database_identity.rs`). A restore that was cut off leaves "not finished" in the database instead of a mark, so half-loaded data is not used and the next restore of the same tenant can go on (`src/identity/restoring.rs`, `tests/identity_live_restore_mysql.rs`).
- **Behaviour change:** backups made with `mysqldump` or `pg_dump` leave the table `tenancy_identity` out, and `tenant:restore` refuses a MySQL dump that holds it. A restore on MySQL and MariaDB always leaves that table, with the tenant's mark.
- Tenants on a registered database server: each request and job asks whether the server is still trusted, also when its pool is open, and each new pool confirms the server's identity. `tenancy:server-distrust` takes the trust back. **API change:** `ServerProbe` has a new method `confirm`, and `ServerStore::set_fingerprint` takes an `Option` (`src/servers/pins.rs`, `src/identity/admission.rs`).
- Cache store `tenant` (`CACHE_STORE=tenant`, `TENANCY_PRO_CACHE_BACKEND=memory|database|redis`): the framework's cache helpers, atomic locks, `rate_limit`, `Throttle`, sign-in throttling, password resets and unique jobs keep to the current tenant without other code changes. It refuses outside a tenant; central code uses the store `central`, `cache::in_central_cache` or the `CentralCache` middleware. `flush` clears one tenant only. A backend it cannot isolate is refused by name at start. `TENANCY_PRO_CACHE_WORKER_KEYS=true` lets queue workers keep their restart, pause and `max_errors` keys in the central entries. The `redis` feature is now for applications too. Tests: `src/cache/isolated/tests/`.
- Modules, their migrations and default data, and **types of tenant** in one JSON file: `AppModules::from_json` (`docs/MODULES.md`, ADR-0016). A migration can need several modules (`with`). The file is checked at the start. New: `tenant:module:check`, `tenant:module:show`, `tenant:module:plan`, `tenant:module:type`, `tenant:create --type`, `current_modules`, `modules_of`, and types in the Admin Console. The Rust way still works. Run `migrate` on the central database: there are two new tables, `tenant_types` and `tenant_module_exceptions`.
- `ModuleGate` now reads the modules of the request's tenant itself. Before, the application had to put `TenantModules` into the request, or every gated route answered 404.
- A module that is turned off for a tenant is remembered as an exception.
- `tenant:convert`, `tenant:copy` and `tenant:discard-old`, and `moves::convert`, `moves::copy` for your own code: move or copy a tenant between SQLite, MySQL, MariaDB and PostgreSQL (ADR-0012). The order is create, clone, verify, then change the central record; the old database is kept until `tenant:discard-old`. Needs the new central migration `2026_12_25_000040_create_tenant_moves_table`. While a tenant moves, its jobs wait and `tenant:migrate`, `tenant:seed`, `tenant:restore`, `tenant:migrate-fresh` and `tenant:db-users` refuse it; `tenant:drop` and `tenant:purge-due` refuse a tenant whose old database is still kept. Nothing begins unless maintenance reaches the visitors (it does with `TenancyServiceProvider::with_http`) and the registered backend and admin serve the new engine (`TenancyBackend::serves`, `TenantAdmin::serves`, new methods that answer no by default). `tenant:copy --with-files` also copies the stored files. A copy takes the type, modules and exceptions of the original. The new database is marked as its tenant's before the switch.
- Behind `PostgresTenancy`, a tenant on a SQLite file can now be dropped with `tenant:drop`.
- Fixed: a tenant created with the id of a dropped one no longer reads the old cache entries, meets its locks, starts in its maintenance, or accepts its sign-in links. `tenant:create`, the console and pending databases clear them first, and **the create now fails when the cache store cannot be reached**. New: `ops::admin::clear_leftovers`, `TENANCY_PRO_TENANT_CACHE_STORES`.
- Fixed: `tenant:seed` refused a module that a tenant has only because another of its modules needs it.
- `.gitattributes` keeps the line ends of the embedded pages, styles and scripts, so a checkout on Windows cannot break the Content-Security-Policy.

### Added

**Isolation and tenant identity**

- Database per tenant. Each tenant's queries run on its own connection, in the framework's scoped default connection. The central database is never used for tenant work.
- Tenant resolvers: `domain`, `subdomain`, `path`, `header`, `query` and `origin`, chosen with `TENANCY_PRO_RESOLVER`. The `subdomain` resolver takes base domains from `TENANCY_PRO_BASE_DOMAINS`. Reserved names (`TENANCY_PRO_RESERVED_NAMES`) cannot become tenants under `subdomain` or `path`.
- Fail closed: a request with no valid tenant gets no data. The central fallback is off, and strict mode refuses it.
- Secrets are a `Secret` type and print as `[redacted]` in `Debug`, `Display` and logs.
- `queue::tenant_unique_id` makes a unique job id per tenant, so one tenant's unique job does not block another tenant's job.
- Mail queued for a tenant carries that tenant with the message. It does not use the caller's context.

**Database engines**

- MySQL and MariaDB (feature `mysql`). Tenant creation, migrations, seeders, pools and the activate, suspend and module commands were run live on MariaDB 10.4 and MySQL 8.4.
- SQLite (feature `sqlite`): one file per tenant. Each tenant's connection points at its own file.
- PostgreSQL (feature `postgres`): one role per tenant, with its own database. The live isolation test passed on PostgreSQL 17 and, earlier, on 16.
- Per-tenant database users for MySQL and MariaDB (opt-in).

**Tenant lifecycle and commands**

- `tenancy:install` sets up a new application (see [docs/INSTALLATION.md](docs/INSTALLATION.md)).
- `tenant:create`, `tenant:list`, `tenant:show`, `tenant:drop`, `tenant:activate`, `tenant:suspend`.
- `tenant:migrate`, `tenant:migrate-status`, `tenant:seed`, `tenancy:check`.
- Modules: `tenant:module:enable` and `tenant:module:disable`. A module can require another one. Disabling keeps the data.
- Deletion after a grace period: `tenant:schedule-drop` and `tenant:purge-due`. Purge makes a backup first unless `--no-backup` is given.
- `tenant:backup` and `tenant:restore`. Run live on MySQL 8.4 and MariaDB 10.4. SQLite is tested on real files. PostgreSQL is newer and less tested.
- `tenant:migrate-fresh` rebuilds one tenant's database. It refuses the central database and a run for all tenants.
- `tenant:rollout` migrates tenants in steps, starting with a few. It can be paused, resumed and cancelled.
- `tenant:pending-create`, `tenant:pending-list`, `tenant:pending-migrate` and `tenant:pending-clear`: databases made ahead of time, so that a new tenant is ready faster.
- `tenant:sync` copies chosen central rows into tenant databases.
- `tenant:run` runs a command once per tenant, with a concurrency limit, `--stop-on-failure` and a result for each tenant (`run_each::RunEach` for code).
- Database servers: `tenancy:server-list`, `tenancy:server-show`, `tenancy:server-status`, `tenancy:server-check`, `tenancy:server-add`, `tenancy:server-remove`, `tenancy:server-trust`.
- Domains: `tenant:domain:attach`, `tenant:domain:detach`, `tenant:domain:list`, `tenant:domain:primary`.
- Diagnostics and reports: `tenant:doctor`, `tenant:usage`, `tenants:count`, `tenant:db-users`.
- Maintenance: `tenant:maintenance on|off|status`, for one tenant, all tenants or the central app.

**Modules and migrations**

- Module catalog: each module has its own migrations and seeders. A tenant runs only the modules it has enabled.
- Migrations and seeders for the central database and for tenants are separate registries.

**Admin Console (off by default)**

- A web console for signed-in operators. It is in the crate under feature `admin-console`, and it does nothing until `TENANCY_PRO_ADMIN=true` and `TenancyAdminProvider` is registered. Set `TENANCY_PRO_ADMIN_HOST` to the central domain it answers on.
- Sign-in uses a single-use link and a one-time code. Roles: viewer, operator and owner.
- Pages: tenants, one-click maintenance and suspend with a reason shown to visitors, create tenant, migrations, modules, homepages, database sizes, error log, jobs and an audit log.
- Restore, scheduled deletion, purge and central migrations have pages too. They stay off until the server sets `TENANCY_PRO_ADMIN_DANGEROUS=true`.
- Commands: `tenancy:admin-token`, `tenancy:admin-operator`, `tenancy:admin-totp`, `tenancy:admin-link`, `tenancy:admin-sessions`, `tenancy:admin-check`.
- The test page (feature `central-console`) is in the console at `/tenancy-pro/tests`. It needs an owner sign-in. `tenancy:demo-link` gives demo sign-in on a development server.

**Error log**

- Failed requests, jobs, commands and migrations are kept in a log (`TENANCY_PRO_ERROR_LOG`, `TENANCY_PRO_ERROR_LOG_DAYS`, `TENANCY_PRO_ERROR_LOG_PER_TENANT`, `TENANCY_PRO_ERROR_LOG_MAX_ROWS`).

**Configuration**

- Every `TENANCY_PRO_*` setting is checked at boot. An invalid value stops the application with a message.
- Pool budget settings: `TENANCY_PRO_POOL_MAX_CONNECTIONS`, `TENANCY_PRO_POOL_MAX_TOTAL_CONNECTIONS`, `TENANCY_PRO_MAX_ACTIVE_POOLS`, `TENANCY_PRO_POOL_IDLE_TIMEOUT`, `TENANCY_PRO_POOL_ACQUIRE_TIMEOUT`.

### Changed

- The package needs `laravel-rust` 0.5.0 (with `laravel-rust-database` and `laravel-rust-core` at the same version).
- The framework repeats a query after a lost connection, writes included, unless it runs in a transaction. Statements that must not run twice now run in a transaction: `CREATE USER` (MySQL) and `CREATE ROLE` (PostgreSQL). `CREATE DATABASE` cannot run in a transaction on PostgreSQL, so its error says the database may already exist.
- Finishing a new tenant reads its row again when the last update gets an error. A lost reply no longer rolls back a finished tenant.

### Known limits

- `tenancy:install` does not turn on maintenance mode by itself. A tenant in maintenance can show an empty 404, or it can stay reachable. Check the maintenance state after install.
- `tenant:drop` makes no backup. Back up the tenant first with `tenant:backup`.
- A restore on MySQL or MariaDB can leave tables that were made after the backup. Check the tables after a restore.
- Restore and scheduled deletion have fixes still under review. Test them on a copy before you rely on them.
- An application with only SQLite tenants does not have some tenant commands.
- Not in this beta: a maintenance page with redirect, conversion of a tenant between database engines, a choice of database, files or both for a backup, a JSON file for modules and tenant types, and the default shared-database mode (ADR-0006).
- Backup and restore of PostgreSQL tenants is experimental: findings of a review are not confirmed as fixed. Use `pg_dump` for data you need.
- Shared-database mode is experimental. After you give a shared tenant its own database, code that still calls `SharedDatabase::run` for it writes to the old shared rows.
- PostgreSQL 13 and 14 have not been run.
