# Requirements

For maintainers and reviewers of `laravel-rust-tenancy-pro`. This is the owner's request, collected on 2026-12-25. The task plan is checked against this list; the state of each item lives in the plan, not here.

**core** = the first release cannot go out without it. **extra** = after the first release.

## Requirements

### Isolation and databases
- **R1 (core)** One database per tenant on MySQL, MariaDB, PostgreSQL and SQLite. No tenant ever reads or writes another tenant's data.
- **R2 (core)** Bounded database connections per tenant, correct under heavy concurrent load.
- **R3 (core)** Cache, locks, rate limits, password resets, sessions, storage, mail and queued jobs are separate per tenant.
- **R4 (core)** Tenants are found by domain, subdomain, path, header or signed-in user. A missing or invalid tenant is refused.
- **R5 (core)** Each tenant can have its own database account, which can be created, repaired and rotated.
- **R6 (core)** A tenant's database says which tenant it belongs to, and connections to registered servers use their pinned certificate.
- **R7 (core)** After a tenant moves, an old cached record never opens the previous database.
- **R8 (core)** Everything works with Redis and without it.

### Tenant life cycle
- **R9 (core)** Create, list, migrate, seed, suspend, activate and delete tenants from commands, without application code. Deletion waits for a grace period and makes a backup first.
- **R10 (core)** Modular migrations that the developer of the application defines in one JSON file: its modules, the migrations and default data of each, what each needs, its rule, and the types of tenant (for example clinic, school, shop) with the modules of each type. One codebase, and each tenant gets only the tables and columns that its type, or an exception for that one tenant, needs. The documents teach this with a complete ERP example.
- **R11 (core)** Migrations can roll out in steps, with canary, pause, resume, cancel and retry.
- **R12 (core)** Per-tenant maintenance mode with a message. While it is on, nothing of the tenant works and every address of it leads to `/maintenance`: a clean, animated page that says maintenance is in progress, asks to try again later, and shows the message.
- **R13 (core)** `storage/tenants/<tenant>/` holds every file of a tenant.

### Backup, restore and conversion
- **R14 (core)** Back up and restore one tenant on all four databases.
- **R15 (core)** A backup holds the database, the tenant's files, or both, as chosen.
- **R16 (core)** A tenant's database can be copied, and converted between SQLite, MySQL, MariaDB and PostgreSQL.
- **R17 (core)** Order of a conversion: create the target, clone, verify several times, update the central database, then switch. The old database is not removed before that, and a failure leaves the tenant on it.

### Admin Console
- **R18 (core)** The console is part of the crate, under `/tenancy-pro`, switched on or off by the environment, and reachable only on the central domain.
- **R19 (core)** Strong access control: sign-in link, server token, second factor, roles, audit trail. Everyone else gets "not found".
- **R20 (core)** Tenant list: the domain shown and opened with one click, rows with errors highlighted, maintenance shown, actions at the end of each row.
- **R21 (core)** Create a tenant and edit its options. Maintenance and suspend with one click and a reason.
- **R22 (core)** Run migrations, backups, restores, deletion and conversion from the console.
- **R23 (core)** Modules with their rules, default data, and a homepage per tenant that can be switched on or off and edited.
- **R24 (core)** Database sizes, and an error log without secrets.
- **R25 (core)** The test page is inside the console, for signed-in administrators only. It never claims more than was tested.
- **R26 (core)** One clean, minimal look for the console and the test page, on desktop and phone, light and dark.

### Package, application and documents
- **R27 (core)** Everything about tenancy is in the crate. An application adds the crate and its provider, and is otherwise a fresh Laravel Rust app.
- **R28 (core)** Works on `laravel-rust` 0.5.0 and offers every feature of `laravel-rust-tenancy` 0.4 that applies, and more.
- **R29 (core)** Measured load and stress tests, database comparison, large SQLite files, queue isolation, with and without Redis.
- **R30 (core)** A professional documentation site outside `docs/`, plus current README, guide and changelog.
- **R31 (core)** The chosen logo (sample 8) everywhere.
- **R32 (core)** A clean repository without stray files, and a package ready to publish.
- **R33 (extra)** Server registry, resource syncing, workflows and shared-database mode.

## Constraints
- **C1** Framework APIs are checked against the source of `laravel-rust` 0.5.0. None are invented.
- **C2** No `unsafe` code. The core stays independent of the framework.
- **C3** Fails closed: no silent fallback to the central database.
- **C4** Credentials never appear in logs, output or `Debug`.
- **C5** Central and tenant migrations and seeders are separate registries.
- **C6** One concern per file, about 300 lines at most.
- **C7** Builds, caches and temporary files stay on the shared build drive, never in the repository.
- **C8** Live tests run only on throw-away servers, never on the owner's data.
- **C9** Commits, pushes and publishing need the owner's explicit yes.
- **C10** Critical rules are also proved with models, and the proofs state what they do not cover.

## Not wanted
- **N1** Tenancy routes, pages, assets or demo tenants inside the application.
- **N2** Public access to the console or the test page.

## Acceptance
- **A1** Format, lint and every test suite pass for the default build and each supported feature set.
- **A2** The live suites pass on MySQL 8.4, MariaDB, PostgreSQL 17 and SQLite, and fail when one tenant can see another's data.
- **A3** A fresh application with only the crate and its provider serves the console, and a browser run through every page finds no problem.
- **A4** The documented setup works when it is followed word for word.
- **A5** An independent security review of the console, backup, restore and conversion has no open finding of medium severity or higher.
- **A6** Stress tests on the final code show no error and no answer from the wrong tenant.
- **A7** The package check passes, and the documents describe what the code does.
