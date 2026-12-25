title: Changes and decisions
description: The most important changes of the development version of TenancyPro, and the decisions behind its design.

# Changes and decisions
> Nothing has been released yet. These are the changes that matter most if you already use a copy of the repository.

[CHANGELOG.md](repo:CHANGELOG.md) has every change, with the files and tests that belong to it.

## Changes you have to act on {#breaking}
- **Laravel Rust 0.5.0 is needed.** Version 0.4.0 no longer works.
- **A tenant's files moved** from `storage/tenants/<id>/` to `files/` inside it. Nothing is moved for you. `SqliteDirectory::new` now means one folder per tenant, and `SqliteDirectory::flat` is the earlier layout.
- **MariaDB needs its own name.** Start `DATABASE_URL` with `mariadb://` and call `with_mariadb()`. Before, session tables failed there.
- **Run the central migrations again.** Scheduled deletion and maintenance have tables of their own, and `tenant:activate` needs the first one.
- **`tenant:restore` asks for more.** It needs `--confirm=<id>`, refuses an active tenant and backs up the current data first.
- **A request without a host, or with two different ones, is a 404.**
- **`TENANCY_PRO_DB_PREFIX` is gone.** It never had an effect.
- **`TenantModules::default()` holds the core module only.**
- **Error types can grow.** A `match` on one of the crate's errors needs a `_` arm.

## Added {#added}
- Maintenance for one tenant, all tenants or the central application.
- Deletion after a grace period, with a backup first.
- Commands to activate and suspend a tenant and to switch modules on and off.
- Request and sign-in limits counted per tenant: `TenantThrottle` and `tenant_login_key`.
- `tenant_unique_id`, so a unique job of one tenant does not hold back the same job of another.
- `MysqlTenancy`, which connects the whole MySQL and MariaDB backend with one call.

## Decisions {#decisions}
Each record says what was decided, why, and what was not chosen.

| Record | Decision |
|---|---|
| [0001](repo:docs/DECISIONS/ADR-0001-framework-package-model.md) | A package on the framework's own APIs, with a core that does not need the framework |
| [0002](repo:docs/DECISIONS/ADR-0002-runtime-tenant-resolution.md) | The tenant is found while the application runs, not built into it |
| [0003](repo:docs/DECISIONS/ADR-0003-module-scoped-migrations.md) | Migrations belong to modules |
| [0004](repo:docs/DECISIONS/ADR-0004-tenant-isolation-scope.md) | What is kept apart, and what is not |
| [0005](repo:docs/DECISIONS/ADR-0005-tenant-db-user.md) | A database user per tenant on MySQL, and [why MariaDB is refused](repo:docs/DECISIONS/ADR-0005-amendment-mariadb.md) |
| [0006](repo:docs/DECISIONS/ADR-0006-database-mode.md) | Every tenant has its own database for now |
| [0007](repo:docs/DECISIONS/ADR-0007-tenant-mail.md) | Mail with a tenant's settings, without changing the global ones |
| [0008](repo:docs/DECISIONS/ADR-0008-tenant-create-order.md) | The order of the steps when a tenant is created |
| [0009](repo:docs/DECISIONS/ADR-0009-sqlite-tenant-connection.md) | How SQLite tenants are connected |
| [0010](repo:docs/DECISIONS/ADR-0010-postgres-tenant-role.md) | A role per tenant on PostgreSQL |
| [0011](repo:docs/DECISIONS/ADR-0011-package-owned-console.md) | The test page belongs to the package |
| [0012](repo:docs/DECISIONS/ADR-0012-tenant-copy-and-conversion.md) | Copying a tenant and moving it to another engine. Planned |
| [0013](repo:docs/DECISIONS/ADR-0013-admin-console.md) | A secured admin console. Beta, off by default |
