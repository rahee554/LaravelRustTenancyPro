# Changelog

All notable changes to `laravel-rust-tenancy-pro` are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0-beta.1] - 2026-12-25

First public beta. The API may still change before 0.1.0. Use it for trials and staging, not yet for production data without a tested backup and restore plan.

Install with the exact version. Cargo does not pick a pre-release for `"0.1"`:

```toml
[dependencies]
laravel-rust-tenancy-pro = "0.1.0-beta.1"
```

Requires Rust 1.99 or newer (edition 2024) and `laravel-rust` 0.5.0.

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
