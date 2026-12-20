# Architecture decision records

The decision log is `plan/DECISIONS.md` (D-001 to D-012, F-001). Each entry there is an ADR. This folder indexes them so readers can find them without the plan folder.

- D-001 to D-004: modules as the unit of migration, routes and visibility. See plan/DECISIONS.md.
- D-005 to D-007: central and tenant migrations and seeders are separate registries; run only when needed.
- D-008: command parity with the PHP package (docs/COMMANDS_PARITY.md).
- D-009: follow the framework's package model (ServiceProvider, Section config).
- D-010: host trust is the framework list plus the tenant resolver.
- D-011: tenant identification is a runtime strategy.
- D-012: one concern per file.
- ADR-0004: tenant isolation scope (docs/DECISIONS/ADR-0004-tenant-isolation-scope.md).
- ADR-0005: reserved for per-tenant database users (ISO-DBUSER-001), not yet written.
- ADR-0006: database mode, default and dedicated (docs/DECISIONS/ADR-0006-database-mode.md).
