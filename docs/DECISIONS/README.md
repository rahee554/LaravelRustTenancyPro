# Architecture decision records

The decision log is `plan/DECISIONS.md` (D-001 to D-013, F-001, and the ARCH-002 decision record). Each entry there is an ADR. This folder indexes them so readers can find them without the plan folder.

- D-001 to D-004: modules as the unit of migration, routes and visibility. See plan/DECISIONS.md.
- D-005 to D-007: central and tenant migrations and seeders are separate registries; run only when needed.
- D-008: command parity with the PHP package (docs/COMMANDS_PARITY.md).
- D-009: follow the framework's package model (ServiceProvider, Section config).
- D-010: host trust is the framework list plus the tenant resolver.
- D-011: tenant identification is a runtime strategy.
- D-012: one concern per file.
- D-013: tenant pool accounting, leases and LRU eviction among idle pools.
- ADR-0001 to ADR-0003: framework package model, runtime tenant resolution and module-scoped migrations (docs/DECISIONS/).
- ADR-0004: tenant isolation scope (docs/DECISIONS/ADR-0004-tenant-isolation-scope.md).
- ADR-0005: per-tenant database users, database-enforced isolation (ISO-DBUSER-001), accepted, opt in, account host `localhost` by default (docs/DECISIONS/ADR-0005-tenant-db-user.md).
- ADR-0005 amendment (rotation): two account names per tenant, `tenant:db-users` (docs/DECISIONS/ADR-0005-amendment-rotation.md).
- ADR-0006: database mode, default and dedicated (docs/DECISIONS/ADR-0006-database-mode.md).
- ADR-0007: tenant mail and tenant mail queueing (docs/DECISIONS/ADR-0007-tenant-mail.md).
- ADR-0008: tenant create order, rollback and scheduled deletion (docs/DECISIONS/ADR-0008-tenant-create-order.md).
- ADR-0009: SQLite tenant connections, `TenantConnection::with_sqlite_directory` (docs/DECISIONS/ADR-0009-sqlite-tenant-connection.md).
- ADR-0015: the package's PostgreSQL TenantAdmin, `PostgresTenancy` (docs/DECISIONS/ADR-0015-postgres-tenant-admin.md).
- ADR-0016 (proposed): modules, migrations and tenant types in one JSON file, `AppModules::from_json` (docs/DECISIONS/ADR-0016-module-file.md).
- ADR-0010: per-tenant PostgreSQL role (PG-ROLE-001), opt in, `CONNECT` on its own database plus data access in one schema, password sent only as a SCRAM-SHA-256 verifier; the live canary passed once on PostgreSQL 16 on 2026-12-21, its CI run is pending (docs/DECISIONS/ADR-0010-postgres-tenant-role.md).
- ADR-0011: package-owned test page, since 2026-12-25 the owner-only section Tests of the Admin Console; accepted; build in progress; opt-in feature `central-console`, one explicit provider, mounted only with `TENANCY_PRO_CONSOLE=true` in `APP_ENV` local or testing, loopback and host guarded; brings its own demo tenants; restores and schedules deletions only for tenants the demo made (docs/DECISIONS/ADR-0011-package-owned-console.md).
- ADR-0012 (proposed): copy a tenant and convert it between SQLite, MySQL, MariaDB and PostgreSQL; the engine becomes a property of each tenant (written, not compiled yet), the old database is kept (docs/DECISIONS/ADR-0012-tenant-copy-and-conversion.md).
- ADR-0013 (proposed): admin console served by the crate, off by default, single-use sign-in link plus a TOTP code, own session, audited jobs (docs/DECISIONS/ADR-0013-admin-console.md).
- ADR-0014: many tenants in one PostgreSQL database with forced row-level security, opt in; other engines are refused; the live test was not run yet (docs/DECISIONS/ADR-0014-shared-database.md).
