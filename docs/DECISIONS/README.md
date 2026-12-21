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
- ADR-0006: database mode, default and dedicated (docs/DECISIONS/ADR-0006-database-mode.md).
- ADR-0007: tenant mail and tenant mail queueing (docs/DECISIONS/ADR-0007-tenant-mail.md).
- ADR-0008: tenant create order, rollback and scheduled deletion (docs/DECISIONS/ADR-0008-tenant-create-order.md).
- ADR-0009: SQLite tenant connections, `TenantConnection::with_sqlite_directory` (docs/DECISIONS/ADR-0009-sqlite-tenant-connection.md).
- ADR-0010: per-tenant PostgreSQL role (PG-ROLE-001), opt in, `CONNECT` on its own database plus data access in one schema, password sent only as a SCRAM-SHA-256 verifier; live canary not run (docs/DECISIONS/ADR-0010-postgres-tenant-role.md).
- ADR-0011: package-owned central test console, proposed; opt-in feature `central-console`, one explicit provider, mounted only with `TENANCY_PRO_CONSOLE=true` in `APP_ENV` local or testing, loopback and host guarded; owner questions open (docs/DECISIONS/ADR-0011-package-owned-console.md).
