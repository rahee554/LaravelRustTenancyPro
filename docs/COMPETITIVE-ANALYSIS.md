# Competitive analysis: laravel-rust-tenancy

Written for: maintainers planning the next laravel-rust-tenancy-pro milestones.

Reviewed: `laravel-rust-tenancy` 0.3.0-beta.1 (published 2026-12-08, MIT, edition 2024, Rust 1.99), read from the published crate source and its README, CHANGELOG and UPGRADE files. Its documentation site was not crawled; statements about its docs come from the README links only.

## What it is

An unofficial, beta package for Laravel Rust. It gives each tenant its own database on PostgreSQL, MySQL or SQLite and routes every request, job, command, cache entry, file and broadcast for a tenant to that database. It pins `laravel-rust` `=0.3.0` and says each release supports exactly one framework version.

Scale: 72 source files, about 40,000 lines including comments, 26 files with tests, and a published security-review history. Downloads are still low (78 at review time), so adoption is early.

## Its feature set

| Area | What it provides |
|---|---|
| Drivers | PostgreSQL (default), MySQL, SQLite, and a single-shared-database mode marked experimental |
| Identification | Subdomain, domain, path and header resolvers |
| Database access | Per-tenant database role (PostgreSQL) or user (MySQL), so the database server refuses another tenant's data, not only the application |
| Tenant scope | Queued jobs, cache, storage, broadcasting, sessions, workflows |
| Operations | `tenancy:install` installer, tenant migrate and status commands, `tenants:db-users` rotation and repair, backups, scheduled deletion, maintenance mode |
| Account features | Impersonation (refused across tenants), tenant-scoped users table, per-tenant settings |
| Fail-closed behaviour | Boot check that stops an unsafe configuration; errors instead of guessing the tenant |
| Security | Published reviews with every finding and its fix; tests that capture `tracing` and `log` output to prove passwords never appear |
| Framework fit | Starter-kit installer, CI check against the framework's tagged starter kit |
| Caching | Database cache store and an optional Redis feature |

## Where it is strong

1. **Database-enforced isolation.** A per-tenant database role or user means a bug in application code still cannot read another tenant's rows. Our current design (ADR-0004) isolates in the application layer only.
2. **Working drivers.** PostgreSQL and SQLite are built. Our roadmap lists them as "not in scope yet".
3. **Operations tooling.** Backups, deletion, rotation, repair and maintenance mode exist. We have migrate, status, seed, tenant create, list, show and drop, and backup and restore (BACKUP-001 still open). We have no scheduled deletion, rotation, repair or maintenance mode.
4. **Published security history.** Findings are public with their fixes, which builds trust.
5. **Breadth.** Impersonation, per-tenant settings and workflows are covered.

## Where it is weak or exposed

1. **Beta and single-version pinning.** Every release tracks one framework patch, and the package relies on hidden framework APIs (its own UPGRADE.md says so). A framework patch can break it.
2. **Early adoption.** 78 downloads and one maintainer. Long-term support is unproven.
3. **Logging.** Tenant identity is not built into structured logs by default, and its own review lists a log-redaction gap as "documented".
4. **Connection-pool behaviour.** The docs say transaction-mode connection poolers need extra settings, and some lock sessions can be ended by `wait_timeout`. Both are documented limits, not fixed.
5. **Single-database mode is experimental.** Strong isolation depends on the database-per-tenant mode.
6. **Scope sprawl.** Roughly 40k lines covering many features makes review and audit harder for a small team.

## What we should build to be stronger

Priorities are ordered by how much they change the isolation guarantee.

| # | Goal | Why it beats them | Our current state |
|---|---|---|---|
| 1 | **Database-enforced isolation as an option**: per-tenant database user on MySQL and PostgreSQL, with grants limited to that tenant's schema | Stops cross-tenant reads even on an application bug | Not planned. Add as ADR-0005 |
| 2 | **Working drivers for MySQL, PostgreSQL and SQLite** behind one trait | Their breadth is their main draw; we match it, then add the MySQL-first tuning | MySQL designed; PostgreSQL and SQLite not built |
| 3 | **Tenant id in every log line, with a canary test per resource** | Closes the open log-isolation question and gives an audit trail | Tenant id and secret redaction built (`src/logging.rs`); lines are tagged, not split. Canary suite planned (ISO-TEST-001) |
| 4 | **Operations tooling**: backup, restore, scheduled deletion, rotation and repair, maintenance mode | Parity with their operations set | Migrate, status, seed, create, list, show, drop, backup, restore. Missing: scheduled deletion, rotation, repair, maintenance mode |
| 5 | **Impersonation with audit and automatic expiry** | Parity, plus a stronger audit requirement | Not planned |
| 6 | **Pool-safe connection handling**: documented pooler modes, keepalive for long locks | Turns their documented limits into tested behaviour | Pool budget and eviction built; pooler modes not |
| 7 | **Compatibility matrix in CI** against every supported framework minor, with a clear support window | Addresses their single-patch pin | Pins `=0.3.0` only |
| 8 | **Smaller modules with a line limit** (D-012, 300 lines) | Easier audit than their 2,500-line command file | Three files over the limit: `src/registry.rs`, `src/modules.rs`, `src/ops/restore/lex.rs` |

## Documentation gap

Their README links to a full documentation site with pages for installation, each driver, isolation, the security reviews, known limits and version pairing. Our docs are one static page plus Markdown files. To compete on documentation we need:

- A known-limits page, stated plainly (we already have this in `docs/SECURITY.md` and the README status section; move it to a dedicated page).
- A version-pairing table, which we have in `docs/INSTALLATION.md` and need to keep in step with releases.
- A per-driver page for each database once drivers exist.
- A security-review history page, copied from our AxonLoop review records.
- A worked example app, which our roadmap already lists as planned (`examples/basic` boots the provider only).

## Next steps (proposed, not yet recorded in AxonLoop)

1. Record ADR-0005 for database-enforced isolation, with the owner question on per-tenant database users.
2. Add AxonLoop tasks, through `axonloop.py project` only, for drivers (MySQL first), backup and deletion, and the compatibility matrix.
3. Add the known-limits and security-history pages to the docs site.

Nothing here has been pushed or published. Publishing to crates.io still needs owner authorization.
